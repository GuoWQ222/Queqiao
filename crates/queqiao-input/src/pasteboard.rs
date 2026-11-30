//! Which of the macOS pasteboard's types the clipboard takes (clipboard_mac.rs), kept apart so it is tested on every
//! system. Types are uniform type identifiers.

/// File URLs, one per pasteboard item (Finder's copy).
pub(crate) const FILE_URL: &str = "public.file-url";
pub(crate) const PNG: &str = "public.png";
pub(crate) const TIFF: &str = "public.tiff";
pub(crate) const TEXT: &str = "public.utf8-plain-text";

/// The markers of content not to be shared or kept (nspasteboard.org): what a password manager copies, and what a
/// program puts there for a moment only. Such content stays on this Mac, as Windows' clipboard-history exclusion and
/// KDE's password hint are honoured on the other systems.
pub(crate) const PRIVATE: [&str; 2] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
];

/// What the clipboard can take from the pasteboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Files,
    Png,
    /// TIFF, turned into PNG (Preview and many older programs copy only TIFF).
    Tiff,
    Text,
}

/// The kinds to try for a pasteboard holding `types`, best first: files (Finder's copy also offers the names as text
/// and the icons as a picture), then a picture, then text. Nothing for private content.
pub(crate) fn kinds<S: AsRef<str>>(types: &[S]) -> Vec<Kind> {
    let has = |wanted: &str| types.iter().any(|t| t.as_ref() == wanted);
    if PRIVATE.iter().any(|marker| has(marker)) {
        return Vec::new();
    }
    [
        (FILE_URL, Kind::Files),
        (PNG, Kind::Png),
        (TIFF, Kind::Tiff),
        (TEXT, Kind::Text),
    ]
    .into_iter()
    .filter(|(name, _)| has(name))
    .map(|(_, kind)| kind)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_before_pictures_before_text() {
        // Finder's copy of a file: its URL, its name, its icon.
        let finder = [
            "public.file-url",
            "public.utf8-plain-text",
            "public.tiff",
            "com.apple.icns",
        ];
        assert_eq!(kinds(&finder), [Kind::Files, Kind::Tiff, Kind::Text]);
        // A screenshot copied: PNG and TIFF.
        assert_eq!(
            kinds(&["public.png", "public.tiff"]),
            [Kind::Png, Kind::Tiff]
        );
        assert_eq!(
            kinds(&["public.utf8-plain-text", "public.html"]),
            [Kind::Text]
        );
        assert!(kinds(&["com.adobe.pdf"]).is_empty());
    }

    #[test]
    fn private_content_is_left_alone() {
        let password = ["public.utf8-plain-text", "org.nspasteboard.ConcealedType"];
        assert!(kinds(&password).is_empty());
        let transient = ["public.png", "org.nspasteboard.TransientType"];
        assert!(kinds(&transient).is_empty());
    }
}
