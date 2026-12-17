use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::core::HSTRING;

const MAX_CACHE: usize = 64;

pub struct DecodedImage {
    pub w: u32,
    pub h: u32,
    pub pbgra: Vec<u8>,
}

struct CacheEntry {
    modified: Option<SystemTime>,
    image: Option<Arc<DecodedImage>>,
}

struct State {
    cache: HashMap<PathBuf, CacheEntry>,
    in_flight: HashSet<PathBuf>,
}

type WakeFn = Arc<dyn Fn() + Send + Sync>;
type DecodeJob = (PathBuf, WakeFn);

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static WORKER: OnceLock<Sender<DecodeJob>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State { cache: HashMap::new(), in_flight: HashSet::new() }))
}

fn modified_of(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

pub fn decode_with_factory(factory: &IWICImagingFactory, path: &Path) -> Option<Arc<DecodedImage>> {
    let wide = HSTRING::from(path.as_os_str());
    // SAFETY: WIC COM calls on a valid factory and frame owned within this scope.
    unsafe {
        let decoder = factory
            .CreateDecoderFromFilename(&wide, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return None;
        }
        let stride = w.checked_mul(4)?;
        let len = (stride as usize).checked_mul(h as usize)?;
        let mut pbgra = vec![0u8; len];
        let fmt = frame.GetPixelFormat().ok()?;
        if fmt == GUID_WICPixelFormat32bppPBGRA {
            frame.CopyPixels(std::ptr::null(), stride, &mut pbgra).ok()?;
        } else {
            let conv = factory.CreateFormatConverter().ok()?;
            conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
                .ok()?;
            conv.CopyPixels(std::ptr::null(), stride, &mut pbgra).ok()?;
        }
        Some(Arc::new(DecodedImage { w, h, pbgra }))
    }
}

pub fn decode_sync(path: &Path) -> Option<Arc<DecodedImage>> {
    let modified = modified_of(path);
    {
        let s = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = s.cache.get(path)
            && entry.modified == modified
        {
            return entry.image.clone();
        }
    }
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: balances the matching CoInitializeEx call on this thread after COM objects drop.
                unsafe { CoUninitialize() };
            }
        }
    }
    // SAFETY: balanced COM init on calling thread; factory drops before ComGuard calls CoUninitialize.
    let img = unsafe {
        let _com = ComGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
        CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .ok()
            .and_then(|f| decode_with_factory(&f, path))
    };
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    if s.cache.len() >= MAX_CACHE {
        s.cache.clear();
    }
    s.cache.insert(path.to_path_buf(), CacheEntry { modified, image: img.clone() });
    img
}

pub enum Lookup {
    Ready(Option<Arc<DecodedImage>>),
    Pending,
}

pub fn lookup_or_decode_async(path: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Lookup {
    let modified = modified_of(path);
    {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = s.cache.get(path)
            && entry.modified == modified
        {
            return Lookup::Ready(entry.image.clone());
        }
        if !s.in_flight.insert(path.to_path_buf()) {
            return Lookup::Pending;
        }
    }
    let tx = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(PathBuf, Arc<dyn Fn() + Send + Sync>)>();
        let _ = std::thread::Builder::new().name("aerozine-wic".into()).spawn(move || {
            // SAFETY: dedicated MTA worker thread for WIC decoding; factory lives for worker lifetime.
            let factory = unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
            };
            while let Ok((path, wake)) = rx.recv() {
                let modified = modified_of(&path);
                let img = factory.as_ref().and_then(|f| decode_with_factory(f, &path));
                {
                    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
                    if s.cache.len() >= MAX_CACHE {
                        s.cache.clear();
                    }
                    s.cache.insert(path.clone(), CacheEntry { modified, image: img });
                    s.in_flight.remove(&path);
                }
                wake();
            }
        });
        tx
    });
    if tx.send((path.to_path_buf(), wake)).is_err() {
        state().lock().unwrap_or_else(|e| e.into_inner()).in_flight.remove(path);
        return Lookup::Ready(None);
    }
    Lookup::Pending
}
