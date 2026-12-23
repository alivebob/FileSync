pub const EXCLUDED_MAX_BYTES: u64 = 10 * 1024;

pub fn excluded_size(bytes: u64) -> bool {
    #[cfg(test)]
    if TINY_FIXTURES.get() {
        return false;
    }
    bytes <= EXCLUDED_MAX_BYTES
}

// Legacy engine tests exercise byte-sized payloads, including empty files.
#[cfg(test)]
thread_local! {static TINY_FIXTURES:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
#[cfg(test)]
pub fn tiny_fixtures() -> impl Drop {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TINY_FIXTURES.set(false);
        }
    }
    TINY_FIXTURES.set(true);
    Reset
}
use std::path::Path;

pub fn excluded_dir(name: &str) -> bool {
    name.eq_ignore_ascii_case(".thumbnails")
}
pub fn excluded_source(path: &str) -> bool {
    if let Some(phone) = path.strip_prefix("mtp://") {
        // Skip device identifier and friendly name.
        phone.split('/').skip(2).any(excluded_dir)
    } else {
        path.split(['\\', '/']).any(excluded_dir)
    }
}

pub const ALL: u8 = 63;
pub const MEDIA: u8 = 3;

// Bit order matches the six choices in the project editor.
pub fn kind(path: &Path) -> u8 {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" | "png" | "apng" | "gif" | "bmp" | "webp" | "heic"
        | "heif" | "avif" | "tif" | "tiff" | "svg" | "ico" | "psd" | "raw" | "arw" | "cr2"
        | "cr3" | "dng" | "nef" | "nrw" | "orf" | "raf" | "rw2" | "pef" | "srw" | "jxl" => 1,
        "mp4" | "mov" | "m4v" | "avi" | "mkv" | "wmv" | "webm" | "flv" | "mpg" | "mpeg"
        | "m2ts" | "mts" | "3gp" | "3g2" | "vob" | "ts" | "mxf" | "asf" | "ogv" | "h264"
        | "hevc" => 2,
        "pdf" | "hwp" | "hwpx" | "hwt" | "doc" | "docx" | "docm" | "xls" | "xlsx" | "xlsm"
        | "ppt" | "pptx" | "pptm" | "csv" | "tsv" | "txt" | "md" | "rtf" | "odt" | "ods"
        | "odp" | "epub" | "pages" | "numbers" | "key" | "html" | "htm" => 4,
        "mp3" | "m4a" | "aac" | "flac" | "ogg" | "oga" | "opus" | "wav" | "wma" | "alac"
        | "aiff" | "aif" | "ape" | "amr" | "mid" | "midi" | "dsf" | "dff" | "m4b" | "caf" => 8,
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "alz" | "egg"
        | "cab" | "lz4" => 16,
        _ => 32,
    }
}
