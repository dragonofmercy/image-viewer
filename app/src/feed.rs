//! Update feed: `latest.json` parsing, version comparison and minisign verification (pure, no I/O).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use minisign_verify::{PublicKey, Signature};
use serde_json::Value;

pub const FEED_URL: &str = "https://github.com/dragonofmercy/image-viewer/releases/latest/download/latest.json";
pub const PUBLIC_KEY: &str = "RWS7RFNDIewf06zOgL84muzNPa43DPBEjEzJXuT8BcE1V3n73poduxa5";

#[derive(Debug, Clone, PartialEq)]
pub struct Latest {
    pub version: String,
    pub download: Option<Download>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub url: String,
    pub signature: String,
}

/// Reads `version` and the `windows-x86_64` platform entry of a Tauri-style `latest.json`.
pub fn parse_latest(json: &str) -> Result<Latest, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let version = root.get("version").and_then(Value::as_str).ok_or("missing version")?.to_string();
    let download = root.pointer("/platforms/windows-x86_64").map(|p| {
        let field = |name: &str| p.get(name).and_then(Value::as_str).map(str::to_string).ok_or(format!("missing {name}"));
        Ok::<_, String>(Download {
            url: field("url")?,
            signature: field("signature")?,
        })
    });
    Ok(Latest { version, download: download.transpose()? })
}

fn parse_version(v: &str) -> Option<[u64; 3]> {
    let mut parts = v.split('.').map(|p| p.parse::<u64>().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

/// Only a strictly higher `x.y.z` counts; anything unparsable is "not newer".
pub fn is_newer(remote: &str, current: &str) -> bool {
    matches!((parse_version(remote), parse_version(current)), (Some(r), Some(c)) if r > c)
}

/// `signature_b64` is the base64 of the whole `.sig` file text. Its trusted comment must name `setup`: an older signed setup is not another version.
pub fn verify(data: &[u8], signature_b64: &str, public_key: &str, setup: &str) -> Result<(), String> {
    let text = STANDARD.decode(signature_b64.trim()).map_err(|e| e.to_string())?;
    let text = String::from_utf8(text).map_err(|e| e.to_string())?;
    let signature = Signature::decode(&text).map_err(|e| e.to_string())?;
    let key = PublicKey::from_base64(public_key).map_err(|e| e.to_string())?;
    key.verify(data, &signature, false).map_err(|e| e.to_string())?;
    // Read after the check above, which covers the trusted comment too.
    let comment = signature.trusted_comment();
    if comment.split('\t').any(|field| field.strip_prefix("file:") == Some(setup)) {
        Ok(())
    } else {
        Err(format!("signature of another file: {comment}"))
    }
}

pub fn setup_name(version: &str) -> String {
    format!("ImageViewer-{version}-setup.exe")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Throwaway Ed25519 key pair (secret key kept outside the repo, under C:\Temp\ImageViewer\test-key).
    pub(crate) const TEST_PUBLIC_KEY: &str = "RWRpHYsFAHGhIGy4corFQDdc8GJSczxWU1IFpM/O4lp2r3xH5+OKt6/j";
    pub(crate) const TEST_PAYLOAD: &[u8] = b"image viewer test payload";
    pub(crate) const TEST_SETUP: &str = "ImageViewer-99.0.0-setup.exe";
    /// Its trusted comment names `TEST_SETUP`.
    pub(crate) const TEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG1pbmlzaWduIHNlY3JldCBrZXkNClJVUnBIWXNGQUhHaElIb0lKMDQ4RnNiSjgrTVd4WkNNRG13b2htbEN5K2tYaXpNSkh2bGNpOVRMS2VBTnk2TFF2cjUvdks0K3gyMFIwVlhxZC9wNFpTazg0d2QyQk11UEJBUT0NCnRydXN0ZWQgY29tbWVudDogZmlsZTpJbWFnZVZpZXdlci05OS4wLjAtc2V0dXAuZXhlDQpRM05DQ3l3Zk5tQlJjZWtaSEFxbjZFL2I2TEE2T004T2FCdlZ2WUd3REV0NXh4ZndSUzFRYVlIWWc1U1hMS0R0Z0trLyt1UXQyTlBCQ0xZNjRpbDNCdz09DQo=";

    #[test]
    fn parses_full_entry() {
        let json = r#"{"version":"2.7.0","notes":"x","platforms":{"windows-x86_64":{"url":"https://example.com/ImageViewer-2.7.0-setup.exe","signature":"c2ln"}}}"#;
        let expected = Latest {
            version: "2.7.0".into(),
            download: Some(Download {
                url: "https://example.com/ImageViewer-2.7.0-setup.exe".into(),
                signature: "c2ln".into(),
            }),
        };
        assert_eq!(parse_latest(json), Ok(expected));
    }

    #[test]
    fn parses_version_only() {
        assert_eq!(parse_latest(r#"{"version":"2.6.0"}"#), Ok(Latest { version: "2.6.0".into(), download: None }));
    }

    #[test]
    fn rejects_bad_json() {
        for json in ["", "{", r#"{"platforms":{}}"#, r#"{"version":"2.7.0","platforms":{"windows-x86_64":{"url":"u"}}}"#] {
            assert!(parse_latest(json).is_err(), "{json:?}");
        }
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("2.10.0", "2.9.0"));
        assert!(is_newer("3.0.0", "2.99.99"));
        for (remote, current) in [("2.6.0", "2.6.0"), ("2.5.9", "2.6.0"), ("2.7", "2.6.0"), ("v2.7.0", "2.6.0"), ("2.7.0-beta", "2.6.0"), ("2.7.0.1", "2.6.0"), ("2.7.0", "garbage")] {
            assert!(!is_newer(remote, current), "{remote} vs {current}");
        }
    }

    #[test]
    fn verifies_signature() {
        assert_eq!(verify(TEST_PAYLOAD, TEST_SIGNATURE, TEST_PUBLIC_KEY, TEST_SETUP), Ok(()));
        let mut tampered = TEST_PAYLOAD.to_vec();
        tampered[0] ^= 1;
        assert!(verify(&tampered, TEST_SIGNATURE, TEST_PUBLIC_KEY, TEST_SETUP).is_err());
        assert!(verify(TEST_PAYLOAD, "not base64!", TEST_PUBLIC_KEY, TEST_SETUP).is_err());
        assert!(verify(TEST_PAYLOAD, TEST_SIGNATURE, PUBLIC_KEY, TEST_SETUP).is_err());
    }

    #[test]
    fn refuses_the_signature_of_another_setup() {
        for name in ["ImageViewer-99.0.1-setup.exe", "ImageViewer-9.0.0-setup.exe", "setup.exe", ""] {
            assert!(verify(TEST_PAYLOAD, TEST_SIGNATURE, TEST_PUBLIC_KEY, name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn names_setup() {
        assert_eq!(setup_name("2.7.0"), "ImageViewer-2.7.0-setup.exe");
    }
}
