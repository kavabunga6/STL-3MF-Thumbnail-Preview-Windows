//! Windows x64 COM boundary for the 3D renderer. Apartment model.
//! The caller owns a successful GetThumbnail result and releases it with DeleteObject.

mod cache;
mod input;
mod worker;
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{
            CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_POINTER,
            E_UNEXPECTED, ERROR_ALREADY_INITIALIZED, S_FALSE, S_OK,
        },
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
            HBITMAP,
        },
        System::Com::{IClassFactory, IClassFactory_Impl, IStream, STGM_SHARE_DENY_NONE},
        UI::Shell::{
            IThumbnailProvider, IThumbnailProvider_Impl,
            PropertiesSystem::{
                IInitializeWithFile, IInitializeWithFile_Impl, IInitializeWithStream,
                IInitializeWithStream_Impl,
            },
            SHCreateStreamOnFileEx, WTS_ALPHATYPE, WTSAT_RGB, WTSAT_UNKNOWN,
        },
    },
    core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, Result, implement},
};

const CLSID: GUID = GUID::from_u128(0xa6363cb0_45e3_4e0c_b7e8_35d82d88ac72);

// One budget across short reads, streaming passes, cache contention and CPU work.
#[derive(Clone, Copy)]
struct Deadline(Instant);
impl Deadline {
    fn new() -> Self {
        Self(Instant::now() + Duration::from_secs(8))
    }
    fn check(self) -> std::result::Result<(), &'static str> {
        (Instant::now() < self.0)
            .then_some(())
            .ok_or("Thumbnail deadline exceeded")
    }
    fn millis_left(self) -> u32 {
        self.0
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u32::MAX as u128 - 1) as u32
    }
}

struct Lifetime {
    objects: usize,
    locks: usize,
}

impl Lifetime {
    fn idle(&self) -> bool {
        self.objects == 0 && self.locks == 0
    }
}

// Keep the unload decision and the last cache release under the same lock.
// Never hold this lock while calling COM or rendering.
fn lifetime() -> MutexGuard<'static, Lifetime> {
    static MODULE: Mutex<Lifetime> = Mutex::new(Lifetime {
        objects: 0,
        locks: 0,
    });
    MODULE.lock().unwrap_or_else(|e| e.into_inner())
}

struct ModuleRef;

impl ModuleRef {
    fn new() -> Self {
        lifetime().objects += 1;
        Self
    }
}

impl Drop for ModuleRef {
    fn drop(&mut self) {
        let mut module = lifetime();
        module.objects -= 1;
        if module.idle() {
            cache::clear();
        }
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if lifetime().idle() { S_OK } else { S_FALSE }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM supplies writable output storage and valid GUIDs when non-null.
    unsafe { out.write(ptr::null_mut()) };
    if clsid.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if unsafe { *clsid } != CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = Factory {
        _module: ModuleRef::new(),
    }
    .into();
    // QueryInterface retains a separate reference owned by the caller.
    unsafe { factory.query(iid, out) }
}

#[implement(IClassFactory)]
struct Factory {
    _module: ModuleRef,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if out.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: the COM caller supplies storage for one interface pointer.
        unsafe { out.write(ptr::null_mut()) };
        if iid.is_null() {
            return Err(E_POINTER.into());
        }
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let provider: IThumbnailProvider = Provider {
            stream: OnceLock::new(),
            _module: ModuleRef::new(),
        }
        .into();
        unsafe { provider.query(iid, out).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        let mut module = lifetime();
        if lock.as_bool() {
            module.locks = module.locks.checked_add(1).ok_or(E_UNEXPECTED)?;
        } else {
            module.locks = module.locks.checked_sub(1).ok_or(E_UNEXPECTED)?;
        }
        Ok(())
    }
}

// IStream can be apartment-bound. Never advertise this provider as agile.
#[implement(
    IThumbnailProvider,
    IInitializeWithStream,
    IInitializeWithFile,
    Agile = false
)]
struct Provider {
    stream: OnceLock<IStream>,
    _module: ModuleRef,
}

impl Provider {
    fn initialize(&self, open: impl FnOnce() -> Result<IStream>) -> Result<()> {
        let already = HRESULT::from_win32(ERROR_ALREADY_INITIALIZED.0);
        if self.stream.get().is_some() {
            return Err(already.into());
        }
        self.stream.set(open()?).map_err(|_| already.into())
    }
}

impl IInitializeWithStream_Impl for Provider_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _mode: u32) -> Result<()> {
        self.initialize(|| stream.ok().cloned())
    }
}

impl IInitializeWithFile_Impl for Provider_Impl {
    fn Initialize(&self, path: &PCWSTR, _mode: u32) -> Result<()> {
        self.initialize(|| {
            if path.is_null() {
                return Err(E_POINTER.into());
            }
            // SAFETY: COM supplies a nul-terminated path. Never open for writing or create.
            unsafe { SHCreateStreamOnFileEx(*path, STGM_SHARE_DENY_NONE.0, 0, false, None) }
        })
    }
}

impl IThumbnailProvider_Impl for Provider_Impl {
    fn GetThumbnail(&self, cx: u32, bitmap: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE) -> Result<()> {
        if bitmap.is_null() || alpha.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: COM supplies writable storage for both outputs. Clear on every failure.
        unsafe {
            bitmap.write(HBITMAP::default());
            alpha.write(WTSAT_UNKNOWN);
        }
        let stream = self.stream.get().ok_or(E_UNEXPECTED)?;
        let size = cx.clamp(32, 1024);
        // Keep parser or renderer panics inside Rust, away from the COM ABI.
        let result = catch_unwind(AssertUnwindSafe(|| {
            let bgra = input::thumbnail(stream, size as usize)?;
            dib(size, &bgra)
        }))
        .map_err(|_| E_UNEXPECTED)??;
        unsafe {
            bitmap.write(result);
            alpha.write(WTSAT_RGB);
        }
        Ok(())
    }
}

fn dib(size: u32, pixels: &[u8]) -> Result<HBITMAP> {
    if !(32..=1024).contains(&size) || pixels.len() != (size * size * 4) as usize {
        return Err(E_INVALIDARG.into());
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = ptr::null_mut();
    // SAFETY: a top-down 32-bit DIB has exactly four bytes per pixel, with aligned rows.
    unsafe {
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            return Err(E_FAIL.into());
        }
        ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
        Ok(bitmap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Graphics::Gdi::{BITMAP, GetObjectW},
        UI::Shell::SHCreateMemStream,
    };

    #[test]
    fn unregistered_com_lifetime_and_bitmap() -> Result<()> {
        const STL: &[u8] = b"solid face\nfacet normal 0 0 1 outer loop\n\
            vertex 0 0 0 vertex 1 0 0 vertex 0 1 0 endloop endfacet\nendsolid face\n";
        let mut raw = ptr::null_mut();
        assert_eq!(DllCanUnloadNow(), S_OK);
        // SAFETY: all interface pointers and outputs are local to this test thread.
        unsafe {
            assert_eq!(
                DllGetClassObject(&GUID::zeroed(), &IClassFactory::IID, &mut raw),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(raw.is_null());
            DllGetClassObject(&CLSID, &IClassFactory::IID, &mut raw).ok()?;
            let factory = IClassFactory::from_raw(raw);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            factory.LockServer(true)?;
            factory.LockServer(false)?;
            assert!(factory.LockServer(false).is_err());
            let provider: IThumbnailProvider = factory.CreateInstance(None)?;
            let mut bitmap = HBITMAP::default();
            let mut alpha = WTSAT_RGB;
            assert!(provider.GetThumbnail(64, &mut bitmap, &mut alpha).is_err());
            assert!(bitmap.is_invalid());
            assert_eq!(alpha, WTSAT_UNKNOWN);
            {
                let invalid: IThumbnailProvider = factory.CreateInstance(None)?;
                let empty = SHCreateMemStream(Some(&[0; 84])).unwrap();
                invalid
                    .cast::<IInitializeWithStream>()?
                    .Initialize(&empty, 0)?;
                assert!(invalid.GetThumbnail(64, &mut bitmap, &mut alpha).is_err());
                assert!(bitmap.is_invalid());
                assert_eq!(alpha, WTSAT_UNKNOWN);
            }
            // The file path fallback must allow saving, renaming or deleting
            // the file before the last COM reference goes away.
            {
                use std::fs::{File, OpenOptions};
                use std::os::windows::ffi::OsStrExt;
                let path = std::env::temp_dir().join(format!(
                    "stl-sharing-{}-{}.stl",
                    std::process::id(),
                    cfg!(feature = "reference")
                ));
                let mut temp = File::create_new(&path).unwrap();
                std::io::Write::write_all(&mut temp, STL).unwrap();
                drop(temp);
                struct Cleanup(std::path::PathBuf);
                impl Drop for Cleanup {
                    fn drop(&mut self) {
                        let _ = std::fs::remove_file(&self.0);
                    }
                }
                let _cleanup = Cleanup(path.clone());
                let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
                for mode in [0, STGM_SHARE_DENY_NONE.0] {
                    let handler: IThumbnailProvider = factory.CreateInstance(None)?;
                    handler
                        .cast::<IInitializeWithFile>()?
                        .Initialize(PCWSTR(wide.as_ptr()), mode)?;
                    drop(OpenOptions::new().write(true).open(&path).unwrap());
                    handler.GetThumbnail(64, &mut bitmap, &mut alpha)?;
                    assert!(DeleteObject(bitmap.into()).as_bool());
                    drop(OpenOptions::new().write(true).open(&path).unwrap());
                    let moved = path.with_extension("renamed.stl");
                    assert!(!moved.exists());
                    std::fs::rename(&path, &moved).unwrap();
                    let _renamed = Cleanup(moved.clone());
                    std::fs::rename(&moved, &path).unwrap();
                }
            }
            drop(factory);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            let init: IInitializeWithStream = provider.cast()?;
            let file: IInitializeWithFile = provider.cast()?;
            let input = SHCreateMemStream(Some(STL)).unwrap();
            init.Initialize(&input, 0)?;
            drop(input);
            assert_eq!(
                file.Initialize(PCWSTR::null(), 0).unwrap_err().code(),
                HRESULT::from_win32(ERROR_ALREADY_INITIALIZED.0)
            );
            for size in [64, 128, 64] {
                provider.GetThumbnail(size, &mut bitmap, &mut alpha)?;
                let mut info = BITMAP::default();
                let bytes = size_of::<BITMAP>() as i32;
                let copied =
                    GetObjectW(bitmap.into(), bytes, Some(ptr::from_mut(&mut info).cast()));
                assert!(DeleteObject(bitmap.into()).as_bool());
                assert_eq!(copied, bytes);
                assert_eq!(alpha, WTSAT_RGB);
                assert_eq!((info.bmWidth, info.bmHeight), (size as i32, size as i32));
                assert_eq!(info.bmBitsPixel, 32);
            }
            assert!(!cache::is_empty());
            // The caller can modify a returned DIB. A cached hit must still
            // supply independent pixels and a separately owned handle.
            let mut other = HBITMAP::default();
            provider.GetThumbnail(64, &mut bitmap, &mut alpha)?;
            provider.GetThumbnail(64, &mut other, &mut alpha)?;
            assert_ne!(bitmap, other);
            assert!(DeleteObject(bitmap.into()).as_bool());
            assert!(DeleteObject(other.into()).as_bool());
            input::check_mutations()?;
            cache::check_parallel_misses();
        }
        assert_eq!(DllCanUnloadNow(), S_OK);
        assert!(cache::is_empty());
        Ok(())
    }
}
