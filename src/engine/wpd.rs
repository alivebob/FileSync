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
    fn download_wpd(d: Ptr, id: W, file: Ptr, tick: Tick, c: Ptr) -> i32;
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
pub struct DeviceError(i32);
impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f,"장치 또는 폴더 접근 실패 (0x{:08X}) · 잠금을 풀고 Android 파일 전송 또는 iPhone의 이 컴퓨터 신뢰를 확인하세요",self.0)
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
    control: bool,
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
pub struct Device(Ptr);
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
        Ok(Self(p))
    }
}
pub trait Transport {
    fn read(&self, parent: &str, control: bool) -> Result<Vec<Entry>>;
    fn download(&self, id: &str, f: &File) -> Result<()>;
    fn create(&self, parent: &str, name: &str, f: Option<&File>, size: u64) -> Result<Entry>;
}
impl Transport for Device {
    fn read(&self, parent: &str, control: bool) -> Result<Vec<Entry>> {
        let mut r = Rows {
            control,
            ..Default::default()
        };
        ok(unsafe { children(self.0, wide(parent).as_ptr(), push, r.ptr()) })?;
        Ok(r.items)
    }
    fn download(&self, id: &str, f: &File) -> Result<()> {
        let mut r = Rows {
            control: true,
            ..Default::default()
        };
        ok(unsafe { download_wpd(self.0, wide(id).as_ptr(), f.as_raw_handle(), tick, r.ptr()) })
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
