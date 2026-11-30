use slint::fontique_012::fontique::{Collection, Script};

const HAN: Script = Script::from_bytes(*b"Hani");

/// Slint asks for the Han fallback without a locale: DirectWrite then answers a Japanese font, which lacks the simplified characters.
pub fn install_fallbacks() {
    prefer_chinese(&mut slint::fontique_012::shared_collection());
}

/// The system choice stays behind it, and alone when YaHei is not installed.
fn prefer_chinese(collection: &mut Collection) {
    let families: Vec<_> = collection.family_id("Microsoft YaHei UI").into_iter().chain(collection.fallback_families(HAN)).collect();
    collection.set_fallbacks(HAN, families.into_iter());
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::fontique_012::fontique::{CollectionOptions, SourceCache};

    #[test]
    fn han_fallback_covers_the_chinese_strings() {
        let mut collection = Collection::new(CollectionOptions { shared: true, system_fonts: true });
        prefer_chinese(&mut collection.clone());
        let family = collection.fallback_families(HAN).next().expect("a Han fallback");
        let info = collection.family(family).expect("an installed family");
        let font = info.default_font().expect("a font");
        let data = font.load(Some(&mut SourceCache::default())).expect("font data");
        let charmap = font.charmap_index().charmap(data.as_ref()).expect("a charmap");
        let strings = include_str!("../../viewer-core/strings/zh-Hans/Resources.resw");
        let missing: String = strings.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).filter(|&c| charmap.map(c).is_none_or(|g| g == 0)).collect();
        assert_eq!(missing, "", "missing from {}", info.name());
    }
}
