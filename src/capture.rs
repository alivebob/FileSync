use chrono::{Datelike, Local, NaiveDate};
use nom_exif::{Exif, ExifIter, ExifTag, MediaParser, MediaSource, TrackInfo, TrackInfoTag};
use std::path::Path;

pub fn captured(path: &Path) -> Option<NaiveDate> {
    let kind = super::filter::kind(path);
    if !matches!(kind, 1 | 2) {
        return None;
    }
    let mut parser = MediaParser::new();
    let source = MediaSource::file_path(path).ok()?;
    if kind == 1 && source.has_exif() {
        let iter: ExifIter = parser.parse(source).ok()?;
        let exif: Exif = iter.into();
        let (time, _) = exif.get(ExifTag::DateTimeOriginal)?.as_time_components()?;
        return (time.year() > 0).then_some(time.date());
    }
    if kind != 2 || !source.has_track() {
        return None;
    }
    let info: TrackInfo = parser.parse(source).ok()?;
    let (time, offset) = info.get(TrackInfoTag::CreateDate)?.as_time_components()?;
    if time.year() < 1905 || time.and_utc().timestamp() == 0 {
        return None;
    }
    if let Some(zone) = offset.filter(|z| z.local_minus_utc() == 0) {
        return Some(
            time.and_local_timezone(zone)
                .single()?
                .with_timezone(&Local)
                .date_naive(),
        );
    }
    Some(time.date())
}
#[test]
fn capture_folders() -> anyhow::Result<()> {
    use super::engine::{run, View, STATE};
    let _guard = super::TEST_LOCK.lock().unwrap();
    let temp = tempfile::tempdir()?;
    let src = temp.path().join("src");
    let dst = temp.path().join("dst");
    std::fs::create_dir(&src)?;
    std::fs::create_dir(&dst)?;
    let mut jpg=b"\xff\xd8\xff\xe1\x00\x48Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1a\0\0\0\0\0\0\0\x01\0\x03\x90\x02\0\x14\0\0\0\x2c\0\0\0\0\0\0\02018:05:12 11:22:33\0\xff\xd9".to_vec();
    jpg.resize(16384, 0);
    std::fs::write(src.join("photo.jpg"), jpg)?;
    let mut mp4 =
        b"\0\0\0\x18ftypisom\0\0\x02\0isommp42\0\0\0\x74moov\0\0\0\x6cmvhd\0\0\0\0".to_vec();
    let seconds = (chrono::NaiveDate::from_ymd_opt(2020, 2, 12)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp()
        + 2082844800) as u32;
    for value in [seconds, seconds, 1000, 3000] {
        mp4.extend(value.to_be_bytes());
    }
    mp4.resize(140, 0);
    mp4.extend(b"\0\0\0\x08mdat");
    mp4.resize(16384, 0);
    std::fs::write(src.join("clip.mp4"), mp4)?;
    std::fs::write(src.join("missing.jpg"), [0u8; 16384])?;
    *STATE.lock().unwrap() = View {
        src: src.display().to_string(),
        dst: dst.display().to_string(),
        created: 2,
        kinds: 3,
        ..Default::default()
    };
    run(&temp.path().join("test.sqlite"), "start")?;
    assert!(dst.join("2018/05/photo.jpg").is_file());
    assert!(dst.join("2020/02/clip.mp4").is_file());
    assert!(dst
        .join(Local::now().format("%Y/%m/missing.jpg").to_string())
        .is_file());
    Ok(())
}
