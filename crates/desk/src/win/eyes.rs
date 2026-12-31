//! Quick eyes: the system keeps a copy of every screen for whoever asks, and
//! says when there is a new one. While nothing changes nothing is copied.
//! Where that is not to be had (a remote session, a turned screen) pictures
//! are taken the old way.
//!
//! There is one copy for the whole program: the hands look at it, and so does
//! the eye that watches between the calls. Whoever fetches what is new notes
//! for the eye where that was.

use super::*;
use std::sync::{Mutex, MutexGuard};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT};

type Got<T> = windows::core::Result<T>;

struct Copy {
    rect: Rect,
    from: IDXGIOutputDuplication,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// How the screen looked last.
    kept: Option<ID3D11Texture2D>,
    /// What the processor can read, of this size.
    read: Option<(ID3D11Texture2D, i32, i32)>,
    /// Where it was drawn since that was last asked, on the desktop.
    drawn: Vec<Rect>,
    /// How many new copies there were.
    count: u64,
}

struct Eyes {
    screens: Vec<Copy>,
}

/// Which screen somebody looked at last, and how many copies of it there had
/// been: others fetch new ones too.
#[derive(Default)]
pub(super) struct Last {
    screen: usize,
    count: u64,
}

// SAFETY: the device is made without the flag that ties it to one thread, and
// nothing of this is touched but under the lock of [`COPIES`].
unsafe impl Send for Eyes {}

#[derive(Default)]
struct Copies {
    eyes: Option<Eyes>,
    /// When they could not be had.
    blind: Option<Instant>,
    /// Somebody wants to know where it was drawn.
    watched: bool,
}

static COPIES: Mutex<Copies> = Mutex::new(Copies { eyes: None, blind: None, watched: false });

fn copies() -> MutexGuard<'static, Copies> {
    COPIES.lock().unwrap_or_else(|p| p.into_inner())
}

impl Copies {
    fn open(&mut self) -> Option<&mut Eyes> {
        if self.eyes.is_none() && self.blind.is_none_or(|b| b.elapsed() > Duration::from_secs(20)) {
            match Eyes::open() {
                Ok(e) => self.eyes = Some(e),
                Err(e) => {
                    self.blind = Some(Instant::now());
                    if std::env::var_os("MECCHA_DESK_TEST").is_some() {
                        eprintln!("pictures the old way: {e}");
                    }
                }
            }
        }
        self.eyes.as_mut()
    }
}

/// How a place looks now; none: it has to be found out the old way.
pub(super) fn see(area: Rect, last: &mut Last) -> Option<Picture> {
    let mut c = copies();
    let seen = c.open()?.see(area, last);
    if seen.is_err() {
        c.eyes = None;
    }
    seen.ok()
}

/// Wait until something on the screen looked at last is new; false: nobody
/// tells.
pub(super) fn next(most: Duration, last: &Last) -> bool {
    copies().eyes.as_mut().is_some_and(|e| e.next(most, last))
}

/// Where it was drawn since this was asked last; none: nobody tells.
pub(super) fn drawn() -> Option<Vec<Rect>> {
    let mut c = copies();
    c.watched = true;
    let fresh = c.eyes.is_none();
    let eyes = c.open()?;
    let mut out = Vec::new();
    for s in &mut eyes.screens {
        if s.update(0).is_err() {
            c.eyes = None;
            return None;
        }
        out.append(&mut s.drawn);
        if fresh {
            out.push(s.rect);
        }
    }
    Some(out)
}

/// Nobody wants to know that any more.
pub(super) fn unwatched() {
    copies().watched = false;
}

/// Nothing is looked at for a while: the copies are let go of, unless they are
/// being watched.
pub(super) fn rest() {
    let mut c = copies();
    if !c.watched {
        c.eyes = None;
    }
}

fn sheet(device: &ID3D11Device, w: u32, h: u32, read: bool) -> Got<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: if read { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
        CPUAccessFlags: if read { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
        ..Default::default()
    };
    let mut out = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }?;
    out.ok_or_else(windows::core::Error::empty)
}

impl Copy {
    /// Take in what is new, waiting so many milliseconds for it. Whether
    /// there was anything.
    fn update(&mut self, wait: u32) -> Got<bool> {
        let (mut wait, mut any) = (wait, false);
        loop {
            let (mut info, mut frame) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            match unsafe { self.from.AcquireNextFrame(wait, &mut info, &mut frame) } {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(any),
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            // Else only the pointer moved.
            let took = match &frame {
                Some(f) if info.LastPresentTime != 0 => {
                    self.note(&info);
                    self.take(&f.cast()?).map(|()| true)
                }
                _ => Ok(false),
            };
            unsafe { self.from.ReleaseFrame() }?;
            if took? {
                self.count += 1;
                (any, wait) = (true, 0);
            }
        }
    }

    /// Where this new copy was drawn.
    fn note(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO) {
        let size = info.TotalMetadataBufferSize as usize;
        let mut new: Vec<RECT> = Vec::new();
        let mut known = size > 0;
        if known {
            let each = std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>();
            let mut moved = vec![DXGI_OUTDUPL_MOVE_RECT::default(); size / each + 1];
            let mut took = 0u32;
            known = unsafe { self.from.GetFrameMoveRects((moved.len() * each) as u32, moved.as_mut_ptr(), &mut took) }.is_ok();
            new.extend(moved.iter().take(took as usize / each).map(|m| m.DestinationRect));
            let each = std::mem::size_of::<RECT>();
            let mut dirty = vec![RECT::default(); size / each + 1];
            let mut took = 0u32;
            known &= unsafe { self.from.GetFrameDirtyRects((dirty.len() * each) as u32, dirty.as_mut_ptr(), &mut took) }.is_ok();
            new.extend(dirty.iter().take(took as usize / each));
        }
        if known {
            self.drawn.extend(new.into_iter().map(rect).map(|r| Rect::new(r.x + self.rect.x, r.y + self.rect.y, r.w, r.h)));
        } else {
            self.drawn = vec![self.rect];
        }
        if self.drawn.len() > 64 {
            self.drawn = vec![self.drawn.iter().fold(Rect::default(), |a, r| a.join(r))];
        }
    }

    fn take(&mut self, new: &ID3D11Texture2D) -> Got<()> {
        if self.kept.is_none() {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { new.GetDesc(&mut desc) };
            self.kept = Some(sheet(&self.device, desc.Width, desc.Height, false)?);
        }
        if let Some(kept) = &self.kept {
            unsafe { self.context.CopyResource(kept, new) };
        }
        Ok(())
    }

    /// A part of this screen, in its own pixels.
    fn part(&mut self, r: Rect) -> Got<Option<Picture>> {
        let Some(kept) = &self.kept else { return Ok(None) };
        if self.read.as_ref().is_none_or(|(_, w, h)| (*w, *h) != (r.w, r.h)) {
            self.read = Some((sheet(&self.device, r.w as u32, r.h as u32, true)?, r.w, r.h));
        }
        let Some((read, ..)) = &self.read else { return Ok(None) };
        let from = D3D11_BOX { left: r.x as u32, top: r.y as u32, front: 0, right: (r.x + r.w) as u32, bottom: (r.y + r.h) as u32, back: 1 };
        unsafe {
            self.context.CopySubresourceRegion(read, 0, 0, 0, 0, kept, 0, Some(&from));
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(read, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let stride = map.RowPitch as usize;
            let data = std::slice::from_raw_parts(map.pData as *const u8, stride * (r.h as usize - 1) + r.w as usize * 4);
            let p = Picture::from_bgra(r.w as u32, r.h as u32, stride, data);
            self.context.Unmap(read, 0);
            Ok(Some(p))
        }
    }
}

impl Eyes {
    fn open() -> std::result::Result<Eyes, String> {
        let mut screens = Vec::new();
        unsafe {
            let all: IDXGIFactory1 = CreateDXGIFactory1().map_err(bad("no graphics"))?;
            for card in (0..).map_while(|i| all.EnumAdapters1(i).ok()) {
                let mut device: Option<(ID3D11Device, ID3D11DeviceContext)> = None;
                for out in (0..).map_while(|i| card.EnumOutputs(i).ok()) {
                    let desc = out.GetDesc().map_err(bad("a screen says nothing of itself"))?;
                    if !desc.AttachedToDesktop.as_bool() {
                        continue;
                    }
                    if desc.Rotation.0 > 1 {
                        return Err("a screen is turned".into());
                    }
                    if device.is_none() {
                        let (mut d, mut c) = (None, None);
                        D3D11CreateDevice(&card, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d), None, Some(&mut c)).map_err(bad("the graphics card gives no device"))?;
                        device = d.zip(c);
                    }
                    let Some((device, context)) = device.clone() else { return Err("the graphics card gives no device".into()) };
                    let from = out.cast::<IDXGIOutput1>().and_then(|o| o.DuplicateOutput(&device)).map_err(bad("the screen is not copied"))?;
                    screens.push(Copy { rect: rect(desc.DesktopCoordinates), from, device, context, kept: None, read: None, drawn: Vec::new(), count: 0 });
                }
            }
        }
        if screens.is_empty() {
            return Err("no screen".into());
        }
        for s in &mut screens {
            // The first copy is the whole screen.
            let end = Instant::now() + Duration::from_millis(200);
            while s.kept.is_none() && Instant::now() < end {
                s.update(50).map_err(bad("the screen is not copied"))?;
            }
            let whole = Rect::new(0, 0, s.rect.w, s.rect.h);
            if s.part(whole).ok().flatten().is_none_or(|p| p.plain()) {
                return Err("the first copy of the screen is empty".into());
            }
        }
        Ok(Eyes { screens })
    }

    /// How a place looks now. An error: these eyes are of no more use.
    fn see(&mut self, area: Rect, last: &mut Last) -> std::result::Result<Picture, String> {
        let gone = bad("the screen is not copied any more");
        let mut whole: Option<Picture> = None;
        for (i, s) in self.screens.iter_mut().enumerate() {
            let r = s.rect.meet(&area);
            if r.empty() {
                continue;
            }
            s.update(0).map_err(&gone)?;
            *last = Last { screen: i, count: s.count };
            let p = s.part(Rect::new(r.x - s.rect.x, r.y - s.rect.y, r.w, r.h)).map_err(&gone)?.ok_or("no copy of the screen yet")?;
            if r == area {
                return Ok(p);
            }
            whole.get_or_insert_with(|| Picture::new(area.w as u32, area.h as u32)).lay(&p, r.x - area.x, r.y - area.y);
        }
        whole.ok_or_else(|| "that place is on no screen".into())
    }

    /// Wait until something on the screen looked at last is new.
    fn next(&mut self, most: Duration, last: &Last) -> bool {
        self.screens.get_mut(last.screen).is_some_and(|s| s.count != last.count || s.update(most.as_millis().max(1) as u32).is_ok())
    }
}
