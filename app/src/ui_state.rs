//! Pure decision logic for command availability and the title prefix (`Context.UpdateButtonsAccessiblity` in 1.x).

use crate::document::Stamp;

#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub loaded: bool,
    /// The last load failed (the error panel shows): a later fix of the file can still be reloaded.
    pub errored: bool,
    pub loading: bool,
    pub saving: bool,
    pub cropping: bool,
    pub modified: bool,
    pub has_path: bool,
    pub folder_count: usize,
    pub has_icon_sizes: bool,
    /// Still drawn from its vector source (an SVG): editing would turn it into a raster.
    pub vector: bool,
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flags {
    pub image_commands: bool,
    pub transform: bool,
    pub save_direct: bool,
    pub open: bool,
    pub file_info: bool,
    pub navigate: bool,
    pub icon_strip: bool,
    pub edit_external: bool,
}

/// The shown file changed on disk (an external editor saved it) and nothing of ours is at stake: it can be decoded again.
pub fn reload_needed(i: &Inputs, shown: Option<Stamp>, on_disk: impl FnOnce() -> Option<Stamp>) -> bool {
    // The file is read only once the cheap checks pass: this runs on every window activation.
    (i.loaded || i.errored) && !i.loading && !i.saving && !i.cropping && !i.modified && i.has_path && shown.is_some_and(|shown| on_disk().is_some_and(|d| d != shown))
}

/// The open cropper owns the whole surface: while it is up every image command is off. A running save turns them off too.
pub fn flags(i: &Inputs) -> Flags {
    let enabled = i.loaded && !i.cropping && !i.saving;
    Flags {
        image_commands: enabled,
        transform: enabled && !i.vector,
        save_direct: enabled && i.modified,
        open: !i.saving,
        file_info: enabled && i.has_path,
        navigate: !i.cropping && !i.saving && i.folder_count > 1,
        // Fullscreen hides the strip in main.slint.
        icon_strip: enabled && i.has_icon_sizes,
        edit_external: enabled && i.has_path && !i.modified,
    }
}

/// Loading text while loading; otherwise the file name (or pasted-content text), with a bullet when modified; `None` when nothing is loaded.
pub fn title_prefix(i: &Inputs, loading_text: &str, pasted_text: &str) -> Option<String> {
    if i.loading {
        return Some(loading_text.to_string());
    }
    if !i.loaded {
        return None;
    }
    let name = i.file_name.as_deref().filter(|_| i.has_path).unwrap_or(pasted_text);
    Some(if i.modified { format!("\u{25CF} {name}") } else { name.to_string() })
}

/// What Escape closes (`Context.EscapeAction`). An open dialog closes itself: its Escape never reaches this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Cropper,
    InfoPane,
    Fullscreen,
    Nothing,
}

/// The first open layer, from the front: cropper, info pane, fullscreen. Never quits.
pub fn escape_target(cropping: bool, info_open: bool, fullscreen: bool) -> Target {
    if cropping {
        Target::Cropper
    } else if info_open {
        Target::InfoPane
    } else if fullscreen {
        Target::Fullscreen
    } else {
        Target::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn at(n: u64) -> Option<Stamp> {
        Some((n, SystemTime::UNIX_EPOCH + Duration::from_secs(n)))
    }

    #[test]
    fn reload_needed_rules() {
        assert!(reload_needed(&file(), at(1), || at(2)));
        assert!(!reload_needed(&file(), at(1), || at(1)));
        assert!(!reload_needed(&file(), at(1), || None));
        assert!(!reload_needed(&file(), None, || at(2)));
        // No file read when the picture cannot be reloaded anyway.
        assert!(!reload_needed(&Inputs { modified: true, ..file() }, at(1), || unreachable!()));
        for i in [
            Inputs { modified: true, ..file() },
            Inputs { loading: true, ..file() },
            Inputs { saving: true, ..file() },
            Inputs { cropping: true, ..file() },
            Inputs { has_path: false, ..file() },
            Inputs { loaded: false, ..file() },
        ] {
            assert!(!reload_needed(&i, at(1), || at(2)));
        }
        // A half-written file failed to decode: the finished write must retry it.
        let errored = Inputs { loaded: false, errored: true, ..file() };
        assert!(reload_needed(&errored, at(1), || at(2)));
        assert!(!reload_needed(&errored, at(1), || at(1)));
    }

    fn file() -> Inputs {
        Inputs {
            loaded: true,
            has_path: true,
            folder_count: 3,
            file_name: Some("a.png".into()),
            ..Inputs::default()
        }
    }

    #[test]
    fn nothing_loaded() {
        let i = Inputs::default();
        assert_eq!(
            flags(&i),
            Flags {
                image_commands: false,
                transform: false,
                save_direct: false,
                open: true,
                file_info: false,
                navigate: false,
                icon_strip: false,
                edit_external: false
            }
        );
        assert_eq!(title_prefix(&i, "L", "P"), None);
    }

    #[test]
    fn loaded_unmodified() {
        let f = flags(&file());
        assert!(f.image_commands && f.navigate && f.file_info && !f.save_direct && !f.icon_strip);
        assert_eq!(title_prefix(&file(), "L", "P").as_deref(), Some("a.png"));
    }

    #[test]
    fn vector_keeps_image_commands_but_not_transform() {
        let i = Inputs { vector: true, ..file() };
        assert!(flags(&i).image_commands && !flags(&i).transform);
        assert!(flags(&file()).transform);
    }

    #[test]
    fn edit_external_needs_a_saved_file() {
        assert!(flags(&file()).edit_external);
        assert!(!flags(&Inputs { modified: true, ..file() }).edit_external);
        assert!(
            !flags(&Inputs {
                loaded: true,
                modified: true,
                ..Inputs::default()
            })
            .edit_external
        );
        assert!(!flags(&Inputs { loaded: true, ..Inputs::default() }).edit_external);
        assert!(!flags(&Inputs { cropping: true, ..file() }).edit_external);
        assert!(!flags(&Inputs { saving: true, ..file() }).edit_external);
        assert!(!flags(&Inputs::default()).edit_external);
    }

    #[test]
    fn modified() {
        let i = Inputs { modified: true, ..file() };
        assert!(flags(&i).save_direct);
        assert_eq!(title_prefix(&i, "L", "P").as_deref(), Some("\u{25CF} a.png"));
    }

    #[test]
    fn pasted() {
        let i = Inputs {
            loaded: true,
            modified: true,
            ..Inputs::default()
        };
        assert!(flags(&i).image_commands && !flags(&i).file_info);
        assert_eq!(title_prefix(&i, "L", "P").as_deref(), Some("\u{25CF} P"));
    }

    #[test]
    fn cropping_disables_everything() {
        let i = Inputs {
            cropping: true,
            modified: true,
            has_icon_sizes: true,
            ..file()
        };
        assert_eq!(
            flags(&i),
            Flags {
                image_commands: false,
                transform: false,
                save_direct: false,
                open: true,
                file_info: false,
                navigate: false,
                icon_strip: false,
                edit_external: false
            }
        );
    }

    #[test]
    fn saving_disables_everything_and_keeps_the_title() {
        let i = Inputs {
            saving: true,
            modified: true,
            has_icon_sizes: true,
            ..file()
        };
        assert_eq!(
            flags(&i),
            Flags {
                image_commands: false,
                transform: false,
                save_direct: false,
                open: false,
                file_info: false,
                navigate: false,
                icon_strip: false,
                edit_external: false
            }
        );
        assert!(flags(&file()).open);
        assert_eq!(title_prefix(&i, "L", "P").as_deref(), Some("\u{25CF} a.png"));
    }

    #[test]
    fn single_file_cannot_navigate() {
        assert!(!flags(&Inputs { folder_count: 1, ..file() }).navigate);
    }

    #[test]
    fn icon_strip_needs_icon_sizes() {
        assert!(flags(&Inputs { has_icon_sizes: true, ..file() }).icon_strip);
    }

    #[test]
    fn escape_backs_out_by_priority_and_never_quits() {
        use Target::*;
        assert_eq!(escape_target(true, true, true), Cropper);
        assert_eq!(escape_target(false, true, true), InfoPane);
        assert_eq!(escape_target(false, false, true), Fullscreen);
        assert_eq!(escape_target(false, false, false), Nothing);
        assert_eq!(escape_target(true, false, false), Cropper);
        assert_eq!(escape_target(false, true, false), InfoPane);
    }

    #[test]
    fn loading_title() {
        let i = Inputs { loading: true, ..Inputs::default() };
        assert_eq!(title_prefix(&i, "Loading", "P").as_deref(), Some("Loading"));
    }
}
