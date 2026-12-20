//! Native user-chosen monitor input for GPU-only lens sampling. Constructing a
//! picker or a PendingConfirm never acquires pixels. The Windows border remains.

use anyhow::{Result, anyhow, bail, ensure};
use std::marker::PhantomData;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCapturePicker, GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_POINTER, HWND, RECT},
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11Texture2D},
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
        },
        System::WinRT::Direct3D11::{
            CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
        },
        UI::Shell::IInitializeWithWindow,
    },
    core::{IInspectable, Interface},
};

pub(crate) type Wake = Arc<dyn Fn() + Send + Sync + 'static>;
pub(crate) type PickResult = Result<PickedMonitor>;

pub(crate) struct PendingMonitorPick {
    rx: Receiver<PickResult>,
    alive: Arc<AtomicBool>,
    cancel: Option<Box<dyn FnOnce()>>,
    _picker: GraphicsCapturePicker,
}
pub(crate) struct PickedMonitor {
    item: GraphicsCaptureItem,
    expected: RECT,
    pub name: String,
}
#[derive(Clone)]
pub(crate) struct VerifiedMonitor(PickedMonitor);

impl Clone for PickedMonitor {
    fn clone(&self) -> Self {
        Self {
            item: self.item.clone(),
            expected: self.expected,
            name: self.name.clone(),
        }
    }
}

pub(crate) fn rect_size(r: RECT) -> Result<SizeInt32> {
    match (r.right.checked_sub(r.left), r.bottom.checked_sub(r.top)) {
        (Some(width), Some(height)) if width > 0 && height > 0 => Ok(SizeInt32 {
            Width: width,
            Height: height,
        }),
        _ => bail!("invalid monitor rectangle"),
    }
}

fn same_size(a: SizeInt32, b: SizeInt32) -> bool {
    a.Width == b.Width && a.Height == b.Height
}

impl PendingMonitorPick {
    pub fn begin(
        owner: HWND,
        expected: RECT,
        monitor_sizes: &[SizeInt32],
        wake: Wake,
    ) -> Result<Self> {
        ensure!(
            GraphicsCaptureSession::IsSupported()?,
            "Windows Graphics Capture unavailable"
        );
        let size = rect_size(expected)?;
        ensure!(
            monitor_sizes
                .iter()
                .filter(|s| same_size(**s, size))
                .count()
                == 1,
            "ambiguous or missing monitor dimensions; no capture started"
        );
        let picker = GraphicsCapturePicker::new()?;
        let initializer: IInitializeWithWindow = picker.cast()?;
        unsafe {
            initializer.Initialize(owner)?;
        }
        let op = picker.PickSingleItemAsync()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let alive = Arc::new(AtomicBool::new(true));
        let send_if_alive = alive.clone();
        op.when(move |result| {
            if !send_if_alive.load(Ordering::Acquire) {
                return;
            }
            let picked = (|| -> PickResult {
                let item =
                    result.map_err(|e| anyhow!("source selection canceled/unavailable: {e}"))?;
                ensure!(!item.as_raw().is_null(), "source selection canceled");
                ensure!(
                    same_size(item.Size()?, size),
                    "pick the declared full monitor, not another source"
                );
                let name = item.DisplayName()?.to_string_lossy();
                Ok(PickedMonitor {
                    item,
                    expected,
                    name,
                })
            })();
            if tx.try_send(picked).is_ok() {
                wake()
            }
        })?;
        Ok(Self {
            rx,
            alive,
            cancel: Some(Box::new(move || {
                let _ = op.Cancel();
            })),
            _picker: picker,
        })
    }

    pub fn take_result(&mut self) -> Option<PickResult> {
        if self.cancel.is_none() {
            return None;
        }
        match self.rx.try_recv() {
            Ok(v) => {
                self.cancel = None;
                Some(v)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.cancel = None;
                Some(Err(anyhow!("source picker closed")))
            }
        }
    }
}

impl Drop for PendingMonitorPick {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if let Some(cancel) = self.cancel.take() {
            cancel()
        }
    }
}

impl PickedMonitor {
    pub fn confirm_entire_display(
        self,
        affirmative: bool,
        live_rect: RECT,
    ) -> Result<VerifiedMonitor> {
        ensure!(affirmative, "entire display not confirmed");
        ensure!(
            live_rect == self.expected,
            "monitor changed before confirmation"
        );
        ensure!(
            same_size(self.item.Size()?, rect_size(live_rect)?),
            "source dimensions changed"
        );
        Ok(VerifiedMonitor(self))
    }
}
impl VerifiedMonitor {
    pub fn monitor_rect(&self) -> RECT {
        self.0.expected
    }
}

struct FrameLease(Direct3D11CaptureFrame);
impl Drop for FrameLease {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

pub(crate) struct GpuFrame<'a> {
    texture: ID3D11Texture2D,
    _lease: FrameLease,
    _pool: PhantomData<&'a CaptureFrames>,
}
impl GpuFrame<'_> {
    pub fn texture(&self) -> &ID3D11Texture2D {
        &self.texture
    }
}

pub(crate) struct CaptureFrames {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    frame_event: Option<i64>,
    closed_event: Option<i64>,
    alive: Arc<AtomicBool>,
    queued: Arc<AtomicBool>,
    source_closed: Arc<AtomicBool>,
}

impl CaptureFrames {
    pub fn start(device: &ID3D11Device, verified: VerifiedMonitor, wake: Wake) -> Result<Self> {
        let PickedMonitor { item, expected, .. } = verified.0;
        let size = rect_size(expected)?;
        ensure!(same_size(size, item.Size()?), "capture source resized");
        ensure!(
            i64::from(size.Width) * i64::from(size.Height) <= 3840 * 2160,
            "monitor exceeds capture budget"
        );
        let dxgi: IDXGIDevice = device.cast()?;
        let d3d: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &d3d,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = match pool.CreateCaptureSession(&item) {
            Ok(s) => s,
            Err(e) => {
                let _ = pool.Close();
                return Err(e.into());
            }
        };
        let mut this = Self {
            item,
            pool,
            session,
            size,
            frame_event: None,
            closed_event: None,
            alive: Arc::new(AtomicBool::new(true)),
            queued: Arc::new(AtomicBool::new(false)),
            source_closed: Arc::new(AtomicBool::new(false)),
        };
        let _ = this.session.SetIsCursorCaptureEnabled(false);
        let _ = this
            .session
            .SetMinUpdateInterval(TimeSpan { Duration: 333_333 });
        let (alive, queued, wake_frame) = (this.alive.clone(), this.queued.clone(), wake.clone());
        let on_frame =
            TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
                if alive.load(Ordering::Acquire) && !queued.swap(true, Ordering::AcqRel) {
                    wake_frame();
                }
                Ok(())
            });
        this.frame_event = Some(this.pool.FrameArrived(&on_frame)?);
        let (alive, closed) = (this.alive.clone(), this.source_closed.clone());
        let on_closed = TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
            closed.store(true, Ordering::Release);
            if alive.load(Ordering::Acquire) {
                wake();
            }
            Ok(())
        });
        this.closed_event = Some(this.item.Closed(&on_closed)?);
        this.session.StartCapture()?;
        Ok(this)
    }

    pub fn take_latest(&self) -> Result<Option<GpuFrame<'_>>> {
        self.queued.store(false, Ordering::Release);
        ensure!(
            !self.source_closed.load(Ordering::Acquire),
            "capture source closed"
        );
        let mut newest = None;
        for _ in 0..2 {
            match self.pool.TryGetNextFrame() {
                Ok(f) if !f.as_raw().is_null() => {
                    newest = Some(FrameLease(f));
                }
                Ok(_) => break,
                Err(e) if e.code() == E_POINTER || e.code().is_ok() => break,
                Err(e) => return Err(e.into()),
            }
        }
        let Some(lease) = newest else { return Ok(None) };
        ensure!(
            same_size(lease.0.ContentSize()?, self.size),
            "capture bounds changed"
        );
        let access: IDirect3DDxgiInterfaceAccess = lease.0.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            texture.GetDesc(&mut desc);
        }
        ensure!(
            desc.Width >= self.size.Width as u32
                && desc.Height >= self.size.Height as u32
                && desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                && desc.SampleDesc.Count == 1,
            "capture texture did not match verified dimensions or format"
        );
        Ok(Some(GpuFrame {
            texture,
            _lease: lease,
            _pool: PhantomData,
        }))
    }
}

impl Drop for CaptureFrames {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if let Some(t) = self.frame_event.take() {
            let _ = self.pool.RemoveFrameArrived(t);
        }
        if let Some(t) = self.closed_event.take() {
            let _ = self.item.RemoveClosed(t);
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
