use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct2D::{D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE, ID2D1Factory1};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_FEATURE_LEVEL};
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_FLAG, ID3D11Device, ID3D11DeviceContext};
use windows::Win32::Graphics::DirectComposition::IDCompositionDesktopDevice;
use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE, IDWriteFactory5};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice, IDXGIFactory1};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, Result, s, w};

type FnD3d11CreateDevice = unsafe extern "system" fn(
    *mut c_void,
    D3D_DRIVER_TYPE,
    HMODULE,
    D3D11_CREATE_DEVICE_FLAG,
    *const D3D_FEATURE_LEVEL,
    u32,
    u32,
    *mut *mut c_void,
    *mut D3D_FEATURE_LEVEL,
    *mut *mut c_void,
) -> HRESULT;

type FnD2d1CreateFactory = unsafe extern "system" fn(
    D2D1_FACTORY_TYPE,
    *const GUID,
    *const D2D1_FACTORY_OPTIONS,
    *mut *mut c_void,
) -> HRESULT;

type FnDWriteCreateFactory = unsafe extern "system" fn(
    DWRITE_FACTORY_TYPE,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type FnDCompositionCreateDevice2 = unsafe extern "system" fn(
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type FnCreateDxgiFactory1 = unsafe extern "system" fn(
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

fn load_symbol(dll: PCWSTR, sym: PCSTR) -> Result<usize> {
    // SAFETY: `dll` and `sym` are static NUL-terminated strings loaded strictly from System32; stays loaded for process lifetime.
    unsafe {
        let h = LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let f = GetProcAddress(h, sym).ok_or_else(windows::core::Error::from_thread)?;
        Ok(f as usize)
    }
}

pub fn d3d11_create_device(
    adapter: Option<&IDXGIAdapter>,
    driver: D3D_DRIVER_TYPE,
    flags: D3D11_CREATE_DEVICE_FLAG,
    sdk_version: u32,
) -> Result<ID3D11Device> {
    static FP: OnceLock<Result<usize>> = OnceLock::new();
    let addr = match FP.get_or_init(|| load_symbol(w!("d3d11.dll"), s!("D3D11CreateDevice"))) {
        Ok(a) => *a,
        Err(e) => return Err(e.clone()),
    };
    let mut out: *mut c_void = std::ptr::null_mut();
    let adapter_ptr = adapter.map_or(std::ptr::null_mut(), Interface::as_raw);
    // SAFETY: `addr` was resolved from d3d11.dll's D3D11CreateDevice with matching ABI.
    unsafe {
        let f: FnD3d11CreateDevice = std::mem::transmute(addr);
        f(
            adapter_ptr,
            driver,
            HMODULE::default(),
            flags,
            std::ptr::null(),
            0,
            sdk_version,
            &mut out,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
        .ok()?;
        let _ctx: Option<ID3D11DeviceContext> = None;
        if out.is_null() {
            return Err(windows::core::Error::empty());
        }
        Ok(ID3D11Device::from_raw(out))
    }
}

pub fn d2d1_create_factory(kind: D2D1_FACTORY_TYPE) -> Result<ID2D1Factory1> {
    static FP: OnceLock<Result<usize>> = OnceLock::new();
    let addr = match FP.get_or_init(|| load_symbol(w!("d2d1.dll"), s!("D2D1CreateFactory"))) {
        Ok(a) => *a,
        Err(e) => return Err(e.clone()),
    };
    let mut out: *mut c_void = std::ptr::null_mut();
    // SAFETY: `addr` was resolved from d2d1.dll's D2D1CreateFactory with matching ABI.
    unsafe {
        let f: FnD2d1CreateFactory = std::mem::transmute(addr);
        f(kind, &ID2D1Factory1::IID, std::ptr::null(), &mut out).ok()?;
        if out.is_null() {
            return Err(windows::core::Error::empty());
        }
        Ok(ID2D1Factory1::from_raw(out))
    }
}

pub fn dwrite_create_factory(kind: DWRITE_FACTORY_TYPE) -> Result<IDWriteFactory5> {
    static FP: OnceLock<Result<usize>> = OnceLock::new();
    let addr = match FP.get_or_init(|| load_symbol(w!("dwrite.dll"), s!("DWriteCreateFactory"))) {
        Ok(a) => *a,
        Err(e) => return Err(e.clone()),
    };
    let mut out: *mut c_void = std::ptr::null_mut();
    // SAFETY: `addr` was resolved from dwrite.dll's DWriteCreateFactory with matching ABI.
    unsafe {
        let f: FnDWriteCreateFactory = std::mem::transmute(addr);
        f(kind, &IDWriteFactory5::IID, &mut out).ok()?;
        if out.is_null() {
            return Err(windows::core::Error::empty());
        }
        Ok(IDWriteFactory5::from_raw(out))
    }
}

pub fn dcomp_create_desktop_device(dxgi: Option<&IDXGIDevice>) -> Result<IDCompositionDesktopDevice> {
    static FP: OnceLock<Result<usize>> = OnceLock::new();
    let addr = match FP.get_or_init(|| load_symbol(w!("dcomp.dll"), s!("DCompositionCreateDevice2"))) {
        Ok(a) => *a,
        Err(e) => return Err(e.clone()),
    };
    let mut out: *mut c_void = std::ptr::null_mut();
    let dev_ptr = dxgi.map_or(std::ptr::null_mut(), Interface::as_raw);
    // SAFETY: `addr` was resolved from dcomp.dll's DCompositionCreateDevice2 with matching ABI.
    unsafe {
        let f: FnDCompositionCreateDevice2 = std::mem::transmute(addr);
        f(dev_ptr, &IDCompositionDesktopDevice::IID, &mut out).ok()?;
        if out.is_null() {
            return Err(windows::core::Error::empty());
        }
        Ok(IDCompositionDesktopDevice::from_raw(out))
    }
}

pub fn create_dxgi_factory1() -> Result<IDXGIFactory1> {
    static FP: OnceLock<Result<usize>> = OnceLock::new();
    let addr = match FP.get_or_init(|| load_symbol(w!("dxgi.dll"), s!("CreateDXGIFactory1"))) {
        Ok(a) => *a,
        Err(e) => return Err(e.clone()),
    };
    let mut out: *mut c_void = std::ptr::null_mut();
    // SAFETY: `addr` was resolved from dxgi.dll's CreateDXGIFactory1 with matching ABI.
    unsafe {
        let f: FnCreateDxgiFactory1 = std::mem::transmute(addr);
        f(&IDXGIFactory1::IID, &mut out).ok()?;
        if out.is_null() {
            return Err(windows::core::Error::empty());
        }
        Ok(IDXGIFactory1::from_raw(out))
    }
}
