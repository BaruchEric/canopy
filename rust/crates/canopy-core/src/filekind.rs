//! File viewer types from core/filekind.ts. Text always goes out as plain text.
pub fn extension(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or_else(String::new, |(_, ext)| ext.to_lowercase())
}

pub fn kind_and_mime(name: &str) -> (&'static str, &'static str) {
    match extension(name).as_str() {
        "png" => ("image", "image/png"),
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "gif" => ("image", "image/gif"),
        "webp" => ("image", "image/webp"),
        "avif" => ("image", "image/avif"),
        "bmp" => ("image", "image/bmp"),
        "ico" => ("image", "image/x-icon"),
        "svg" => ("image", "image/svg+xml"),
        "mp4" | "m4v" => ("video", "video/mp4"),
        "webm" => ("video", "video/webm"),
        "mov" => ("video", "video/quicktime"),
        "mp3" => ("audio", "audio/mpeg"),
        "m4a" => ("audio", "audio/mp4"),
        "wav" => ("audio", "audio/wav"),
        "ogg" => ("audio", "audio/ogg"),
        "flac" => ("audio", "audio/flac"),
        "pdf" => ("pdf", "application/pdf"),
        "zip" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "tar" | "dmg" | "iso"
        | "pkg" | "exe" | "dll" | "so" | "dylib" | "a" | "o" | "obj" | "class" | "jar" | "war"
        | "wasm" | "node" | "bin" | "dat" | "db" | "sqlite" | "sqlite3" | "woff" | "woff2"
        | "ttf" | "otf" | "eot" | "psd" | "ai" | "sketch" | "fig" | "xcf" | "heic" | "tif"
        | "tiff" | "raw" | "cr2" | "nef" | "mkv" | "avi" | "wmv" | "doc" | "docx" | "xls"
        | "xlsx" | "ppt" | "pptx" | "key" | "numbers" | "pages" | "lockb" | "pyc" => {
            ("binary", "application/octet-stream")
        }
        _ => ("text", "text/plain; charset=utf-8"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_mime_types_match_the_browser() {
        assert_eq!(extension("path/foo.É"), "é");
        for (name, kind, mime) in [
            ("a/b.PNG", "image", "image/png"),
            ("clip.webm", "video", "video/webm"),
            ("a.pdf", "pdf", "application/pdf"),
            ("Makefile", "text", "text/plain; charset=utf-8"),
            ("index.html", "text", "text/plain; charset=utf-8"),
            ("logo.svg", "image", "image/svg+xml"),
            ("bun.lockb", "binary", "application/octet-stream"),
            (".png", "text", "text/plain; charset=utf-8"),
        ] {
            assert_eq!(kind_and_mime(name), (kind, mime));
        }
    }
}
