//! Where the screen changed, from desktop duplication: its dirty and moved
//! rectangles. Only they are read here; pixels come from `screen`.

use crate::Rect;
use ::windows::core::Interface;
use ::windows::Win32::Foundation::{HMODULE, RECT};
use ::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use ::windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION,
};
use ::windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT,
};
use anyhow::{anyhow, Result};
use std::time::Duration;

/// The primary monitor's duplication.
pub struct Damage(IDXGIOutputDuplication);

impl Damage {
    pub fn open() -> Result<Damage> {
        let mut device: Option<ID3D11Device> = None;
        // SAFETY: the out-pointer outlives the call.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        }?;
        let device = device.ok_or_else(|| anyhow!("no display device"))?;
        let dxgi: IDXGIDevice = device.cast()?;
        // SAFETY: a live device.
        let adapter = unsafe { dxgi.GetAdapter() }?;
        // The primary monitor is the one the desktop's coordinates start at.
        // SAFETY: a live adapter, and each output it gives.
        let primary = (0..)
            .map_while(|n| unsafe { adapter.EnumOutputs(n) }.ok())
            .find(|output| {
                unsafe { output.GetDesc() }
                    .is_ok_and(|d| d.DesktopCoordinates.left == 0 && d.DesktopCoordinates.top == 0)
            })
            .ok_or_else(|| anyhow!("the primary monitor is on another adapter"))?;
        let output: IDXGIOutput1 = primary.cast()?;
        // SAFETY: a live output and the device made on its adapter.
        Ok(Damage(unsafe { output.DuplicateOutput(&device) }?))
    }

    /// Sleeps until the desktop is presented, at most `within`; what changed.
    pub fn wait(&mut self, within: Duration) -> Result<Vec<Rect>> {
        let ms = u32::try_from(within.as_millis()).unwrap_or(u32::MAX);
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut frame = None;
        // SAFETY: both out-pointers outlive the call.
        match unsafe { self.0.AcquireNextFrame(ms, &mut info, &mut frame) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        }
        let areas = self.areas(info.TotalMetadataBufferSize);
        // SAFETY: the frame acquired above.
        unsafe { self.0.ReleaseFrame() }?;
        areas
    }

    /// The held frame's rectangles; `bytes` is room enough for either kind.
    fn areas(&self, bytes: u32) -> Result<Vec<Rect>> {
        let bytes = bytes as usize;
        if bytes == 0 {
            return Ok(Vec::new());
        }
        let area = |r: RECT| Rect {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        };
        let mut moved =
            vec![DXGI_OUTDUPL_MOVE_RECT::default(); bytes / size_of::<DXGI_OUTDUPL_MOVE_RECT>()];
        let mut dirty = vec![RECT::default(); bytes / size_of::<RECT>()];
        let (mut moved_bytes, mut dirty_bytes) = (0, 0);
        // SAFETY: each buffer holds the number of bytes passed with it.
        unsafe {
            self.0.GetFrameMoveRects(
                size_of_val(moved.as_slice()) as u32,
                moved.as_mut_ptr(),
                &mut moved_bytes,
            )?;
            self.0.GetFrameDirtyRects(
                size_of_val(dirty.as_slice()) as u32,
                dirty.as_mut_ptr(),
                &mut dirty_bytes,
            )?;
        }
        moved.truncate(moved_bytes as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
        dirty.truncate(dirty_bytes as usize / size_of::<RECT>());
        Ok(moved
            .iter()
            .map(|m| area(m.DestinationRect))
            .chain(dirty.into_iter().map(area))
            .collect())
    }
}
