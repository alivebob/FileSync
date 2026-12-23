use super::*;
use std::{ffi::c_void, os::windows::io::AsRawHandle};
type Ptr = *mut c_void;
type W = *const u16;
type Row = extern "C" fn(Ptr, W, W, i32, u64, u64, u64) -> bool;
type Tick = extern "C" fn(Ptr) -> bool;
extern "C" {
    fn apartment(dialog: bool) -> i32;
    fn uninit();
    #[cfg(test)]
    fn dialog_probe() -> i32;
    fn pick_path(hwnd: Ptr, row: Row, c: Ptr) -> i32;
    fn devices(row: Row, c: Ptr) -> i32;
    fn connect_wpd(id: W, write: bool, d: *mut Ptr) -> i32;
    fn device_profile(d: Ptr, receive: extern "C" fn(Ptr, W, W, W, bool), ctx: Ptr) -> i32;
    fn disconnect_wpd(d: Ptr);
    fn children(d: Ptr, p: W, row: Row, c: Ptr) -> i32;
    fn download_wpd(
        d: Ptr,
        id: W,
        file: Ptr,
        tick: Tick,
        c: Ptr,
        observe: extern "C" fn(Ptr, *const u8, u32),
    ) -> i32;
    fn create_wpd(d: Ptr, p: W, name: W, file: Ptr, size: u64, row: Row, tick: Tick, c: Ptr)
        -> i32;
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
unsafe fn string(p: W) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}
#[derive(Debug)]
pub struct DeviceError(pub(super) i32);
impl DeviceError {
    pub fn disconnected(&self) -> bool {
        matches!(
            self.0 as u32,
            0x8007048F | 0x80010108 | 0x800706BA | 0x80070037
        )
    }
}
impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "휴대폰 접근 실패 (0x{:08X})", self.0)
    }
}
impl std::error::Error for DeviceError {}
fn ok(hr: i32) -> Result<()> {
    if hr < 0 {
        return Err(DeviceError(hr).into());
    }
    Ok(())
}
pub struct Com;
impl Com {
    pub fn init(dialog: bool) -> Result<Self> {
        ok(unsafe { apartment(dialog) })?;
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { uninit() }
    }
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub folder: bool,
    pub size: u64,
    pub stamp: u64,
    pub created: u64,
}
#[derive(Default)]
struct Rows {
    items: Vec<Entry>,
    problems: Vec<(String, i32)>,
    control: bool,
    stream: Option<Stream>,
}
struct Stream {
    hasher: blake3::Hasher,
    start: Instant,
    bytes: u64,
}
extern "C" fn observe(c: Ptr, p: *const u8, n: u32) {
    let rows = unsafe { &mut *(c as *mut Rows) };
    if let Some(s) = &mut rows.stream {
        s.hasher
            .update(unsafe { std::slice::from_raw_parts(p, n as usize) });
        s.bytes += n as u64;
        let mut v = state();
        v.download_rate = (v.download_bytes + s.bytes) as f64
            / (v.download_time + s.start.elapsed().as_secs_f64()).max(0.001);
    }
}
impl Rows {
    fn ptr(&mut self) -> Ptr {
        self as *mut _ as Ptr
    }
}
extern "C" fn tick(c: Ptr) -> bool {
    !unsafe { &*(c as *const Rows) }.control || check().is_ok()
}
extern "C" fn push(c: Ptr, id: W, name: W, dir: i32, size: u64, stamp: u64, created: u64) -> bool {
    let r = unsafe { &mut *(c as *mut Rows) };
    if dir < 0 {
        let mut label = unsafe { string(name) };
        if label.is_empty() {
            label = format!("장치 항목 {}", unsafe { string(id) })
        }
        r.problems.push((label, size as i32));
        return tick(c);
    }
    r.items.push(Entry {
        id: unsafe { string(id) },
        name: unsafe { string(name) },
        folder: dir != 0,
        size,
        stamp: if stamp == 0 { created } else { stamp },
        created,
    });
    tick(c)
}
pub fn list() -> Result<Vec<Entry>> {
    let mut r = Rows::default();
    ok(unsafe { devices(push, r.ptr()) })?;
    // Windows also registers mounted disk volumes under WPDBUSENUM.
    r.items
        .retain(|e| !e.id.to_lowercase().contains(r"swd#wpdbusenum#{"));
    Ok(r.items)
}
#[test]
fn folder_dialog_accepts_shell_items() -> Result<()> {
    let _com = Com::init(true)?;
    ok(unsafe { dialog_probe() })
}
pub fn pick(hwnd: usize) -> Result<Vec<Entry>> {
    let _com = Com::init(true)?;
    let mut r = Rows::default();
    ok(unsafe { pick_path(hwnd as Ptr, push, r.ptr()) })?;
    Ok(r.items)
}
#[derive(Default)]
pub struct Properties {
    pub maker: String,
    pub model: String,
    pub protocol: String,
    pub phone: bool,
}
extern "C" fn receive_profile(c: Ptr, maker: W, model: W, protocol: W, phone: bool) {
    unsafe {
        *(c as *mut Properties) = Properties {
            maker: string(maker),
            model: string(model),
            protocol: string(protocol),
            phone,
        };
    }
}
pub struct Device(Ptr, String);
impl Device {
    pub fn properties(&self) -> Properties {
        let mut info = Properties::default();
        // Drivers may omit individual properties. Fall back to USB identifiers.
        unsafe {
            device_profile(self.0, receive_profile, &mut info as *mut _ as Ptr);
        }
        info
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        unsafe { disconnect_wpd(self.0) }
    }
}
impl Device {
    pub fn open(id: &str, write: bool) -> Result<Self> {
        let mut p = std::ptr::null_mut();
        ok(unsafe { connect_wpd(wide(id).as_ptr(), write, &mut p) })?;
        Ok(Self(p, id.into()))
    }
}
pub type Listing = (Vec<Entry>, Vec<(String, i32)>);
pub trait Transport {
    fn enumerate(&self, parent: &str, control: bool) -> Result<Listing> {
        Ok((self.read(parent, control)?, vec![]))
    }
    fn online(&self) -> bool {
        true
    }
    fn read(&self, parent: &str, control: bool) -> Result<Vec<Entry>>;
    fn download(&self, id: &str, f: &File) -> Result<()>;
    fn receive(&self, id: &str, f: &File) -> Result<blake3::Hash> {
        use std::io::Seek;
        self.download(id, f)?;
        let mut reader = f.try_clone()?;
        reader.rewind()?;
        hash(reader)
    }
    fn create(&self, parent: &str, name: &str, f: Option<&File>, size: u64) -> Result<Entry>;
}
impl Transport for Device {
    fn online(&self) -> bool {
        list().is_ok_and(|items| items.iter().any(|e| e.id.eq_ignore_ascii_case(&self.1)))
    }
    fn read(&self, parent: &str, control: bool) -> Result<Vec<Entry>> {
        let (items, errors) = self.enumerate(parent, control)?;
        if let Some((name, hr)) = errors.first() {
            return Err(DeviceError(*hr)).with_context(|| format!("[항목 정보 조회] {name}"));
        }
        Ok(items)
    }
    fn enumerate(&self, parent: &str, control: bool) -> Result<Listing> {
        let mut r = Rows {
            control,
            ..Default::default()
        };
        ok(unsafe { children(self.0, wide(parent).as_ptr(), push, r.ptr()) })?;
        Ok((r.items, r.problems))
    }
    fn download(&self, id: &str, f: &File) -> Result<()> {
        let mut r = Rows {
            control: true,
            ..Default::default()
        };
        ok(unsafe {
            download_wpd(
                self.0,
                wide(id).as_ptr(),
                f.as_raw_handle(),
                tick,
                r.ptr(),
                observe,
            )
        })
    }
    fn receive(&self, id: &str, f: &File) -> Result<blake3::Hash> {
        let mut r = Rows {
            control: true,
            stream: Some(Stream {
                hasher: blake3::Hasher::new(),
                start: Instant::now(),
                bytes: 0,
            }),
            ..Default::default()
        };
        ok(unsafe {
            download_wpd(
                self.0,
                wide(id).as_ptr(),
                f.as_raw_handle(),
                tick,
                r.ptr(),
                observe,
            )
        })?;
        let stream = r.stream.unwrap();
        let mut v = state();
        v.download_time += stream.start.elapsed().as_secs_f64();
        v.download_bytes += stream.bytes;
        Ok(stream.hasher.finalize())
    }
    fn create(&self, parent: &str, name: &str, f: Option<&File>, size: u64) -> Result<Entry> {
        let mut r = Rows {
            control: true,
            ..Default::default()
        };
        ok(unsafe {
            create_wpd(
                self.0,
                wide(parent).as_ptr(),
                wide(name).as_ptr(),
                f.map(|a| a.as_raw_handle()).unwrap_or(std::ptr::null_mut()),
                size,
                push,
                tick,
                r.ptr(),
            )
        })?;
        r.items.pop().context("장치 파일 식별자 누락")
    }
}
