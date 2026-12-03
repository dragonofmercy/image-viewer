//! Shooting details of the info pane, decoded from the EXIF blob kept for saving. The blob comes from an untrusted file: a field that is
//! missing or malformed is left out, the rest still shows.

use std::time::SystemTime;

use exif::{Exif, In, Reader, Tag, Value};

/// What the info pane shows of a photo's EXIF; empty strings and `None` for what the file does not carry.
#[derive(Debug, Default, PartialEq)]
pub struct Shooting {
    pub camera: String,
    pub lens: String,
    /// Aperture, exposure time, ISO and focal length, in that order, each already formatted ("f/2.8", "1/250 s", "ISO 100", "50 mm").
    pub settings: Vec<String>,
    /// Date taken, a local wall-clock time as cameras record it.
    pub taken: Option<SystemTime>,
    /// Latitude and longitude in decimal degrees.
    pub position: Option<(f64, f64)>,
}

impl Shooting {
    pub fn read(exif: &[u8]) -> Shooting {
        let Ok(exif) = Reader::new().read_raw(exif.to_vec()) else { return Shooting::default() };
        let settings = [
            rational(&exif, Tag::FNumber).filter(|f| *f > 0.0).map(|f| format!("f/{}", decimal(f))),
            rational(&exif, Tag::ExposureTime).filter(|t| *t > 0.0).map(exposure),
            uint(&exif, Tag::PhotographicSensitivity).filter(|iso| *iso > 0).map(|iso| format!("ISO {iso}")),
            rational(&exif, Tag::FocalLength).filter(|f| *f > 0.0).map(|f| format!("{} mm", decimal(f))),
        ];
        Shooting {
            camera: camera(&ascii(&exif, Tag::Make), &ascii(&exif, Tag::Model)),
            lens: ascii(&exif, Tag::LensModel),
            settings: settings.into_iter().flatten().collect(),
            taken: taken(&exif),
            position: position(&exif),
        }
    }
}

fn ascii(exif: &Exif, tag: Tag) -> String {
    match exif.get_field(tag, In::PRIMARY).map(|f| &f.value) {
        Some(Value::Ascii(parts)) => parts.first().map(|s| String::from_utf8_lossy(s).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

fn rational(exif: &Exif, tag: Tag) -> Option<f64> {
    match &exif.get_field(tag, In::PRIMARY)?.value {
        Value::Rational(v) => v.first().map(|r| r.to_f64()).filter(|f| f.is_finite()),
        _ => None,
    }
}

fn uint(exif: &Exif, tag: Tag) -> Option<u32> {
    exif.get_field(tag, In::PRIMARY)?.value.get_uint(0)
}

/// "Canon" + "Canon EOS R6" gives "Canon EOS R6"; "NIKON CORPORATION" + "NIKON D750" gives "NIKON D750": the model mostly repeats the brand.
fn camera(make: &str, model: &str) -> String {
    let brand = make.split_whitespace().next().unwrap_or("");
    if model.is_empty() {
        make.to_string()
    } else if brand.is_empty() || model.to_lowercase().contains(&brand.to_lowercase()) {
        model.to_string()
    } else {
        format!("{make} {model}")
    }
}

/// At most one decimal, none when it is zero: 2.8, 8, 50.
fn decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 { format!("{rounded:.0}") } else { format!("{rounded:.1}") }
}

/// Under a second as a fraction (1/250 s), else in seconds (2 s, 1.3 s).
fn exposure(seconds: f64) -> String {
    if seconds < 1.0 { format!("1/{} s", (1.0 / seconds).round()) } else { format!("{} s", decimal(seconds)) }
}

fn taken(exif: &Exif) -> Option<SystemTime> {
    use chrono::TimeZone;
    let text = [Tag::DateTimeOriginal, Tag::DateTime].into_iter().map(|t| ascii(exif, t)).find(|s| !s.is_empty())?;
    let naive = chrono::NaiveDateTime::parse_from_str(&text, "%Y:%m:%d %H:%M:%S").ok()?;
    chrono::Local.from_local_datetime(&naive).earliest().map(SystemTime::from)
}

fn position(exif: &Exif) -> Option<(f64, f64)> {
    let lat = coordinate(exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, 'S')?;
    let lon = coordinate(exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, 'W')?;
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some((lat, lon))
}

/// Degrees, minutes and seconds to signed decimal degrees.
fn coordinate(exif: &Exif, tag: Tag, reference: Tag, negative: char) -> Option<f64> {
    let Value::Rational(dms) = &exif.get_field(tag, In::PRIMARY)?.value else { return None };
    let [d, m, s] = dms.get(..3)? else { return None };
    let value = d.to_f64() + m.to_f64() / 60.0 + s.to_f64() / 3600.0;
    let sign = if ascii(exif, reference).starts_with(negative) { -1.0 } else { 1.0 };
    value.is_finite().then_some(sign * value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use exif::experimental::Writer;
    use exif::{Field, Rational};

    fn ascii_field(tag: Tag, text: &str) -> Field {
        Field {
            tag,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![text.as_bytes().to_vec()]),
        }
    }

    fn rational_field(tag: Tag, values: &[(u32, u32)]) -> Field {
        Field {
            tag,
            ifd_num: In::PRIMARY,
            value: Value::Rational(values.iter().map(|&(num, denom)| Rational { num, denom }).collect()),
        }
    }

    fn blob(fields: &[Field]) -> Vec<u8> {
        let mut writer = Writer::new();
        for f in fields {
            writer.push_field(f);
        }
        let mut out = std::io::Cursor::new(Vec::new());
        writer.write(&mut out, true).expect("write exif");
        out.into_inner()
    }

    #[test]
    fn reads_a_full_photo() {
        let fields = [
            ascii_field(Tag::Make, "NIKON CORPORATION"),
            ascii_field(Tag::Model, "NIKON D750"),
            ascii_field(Tag::LensModel, "24-70mm f/2.8"),
            rational_field(Tag::FNumber, &[(28, 10)]),
            rational_field(Tag::ExposureTime, &[(1, 250)]),
            Field {
                tag: Tag::PhotographicSensitivity,
                ifd_num: In::PRIMARY,
                value: Value::Short(vec![400]),
            },
            rational_field(Tag::FocalLength, &[(50, 1)]),
            ascii_field(Tag::DateTimeOriginal, "2015:05:04 08:23:20"),
            ascii_field(Tag::GPSLatitudeRef, "N"),
            rational_field(Tag::GPSLatitude, &[(46, 1), (24, 1), (36, 1)]),
            ascii_field(Tag::GPSLongitudeRef, "W"),
            rational_field(Tag::GPSLongitude, &[(6, 1), (55, 1), (39, 1)]),
        ];
        let s = Shooting::read(&blob(&fields));
        assert_eq!(s.camera, "NIKON D750");
        assert_eq!(s.lens, "24-70mm f/2.8");
        assert_eq!(s.settings, ["f/2.8", "1/250 s", "ISO 400", "50 mm"]);
        let expected = chrono::Local.from_local_datetime(&chrono::NaiveDate::from_ymd_opt(2015, 5, 4).unwrap().and_hms_opt(8, 23, 20).unwrap()).earliest().map(SystemTime::from);
        assert_eq!(s.taken, expected);
        let (lat, lon) = s.position.expect("position");
        assert!((lat - 46.41).abs() < 1e-9 && (lon + 6.9275).abs() < 1e-9, "{lat} {lon}");
    }

    #[test]
    fn keeps_what_is_valid_and_drops_the_rest() {
        let fields = [
            ascii_field(Tag::Make, "Canon"),
            ascii_field(Tag::Model, "EOS R6"),
            rational_field(Tag::FNumber, &[(8, 0)]),
            rational_field(Tag::ExposureTime, &[(13, 10)]),
            ascii_field(Tag::DateTimeOriginal, "0000:00:00 00:00:00"),
            rational_field(Tag::GPSLatitude, &[(46, 1)]),
        ];
        let s = Shooting::read(&blob(&fields));
        assert_eq!(s.camera, "Canon EOS R6");
        assert_eq!(s.settings, ["1.3 s"]);
        assert_eq!((s.taken, s.position, s.lens.as_str()), (None, None, ""));
    }

    #[test]
    fn garbage_gives_nothing() {
        assert_eq!(Shooting::read(b"not exif at all"), Shooting::default());
        assert_eq!(Shooting::read(&[]), Shooting::default());
    }
}
