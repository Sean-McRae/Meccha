//! Windows: what a loudspeaker plays (WASAPI loopback), or what one program
//! with all it started plays, wherever it is heard (process loopback, Windows
//! 10 version 2004 and later).

use crate::mix::Mixer;
use crate::who::{heads, under, Process};
use crate::{Played, Result, Running, Target, CHANNELS, RATE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::{Duration, Instant};
use windows::core::{Interface, Ref, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, ActivateAudioInterfaceAsync, AudioSessionStateActive, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, IMMEndpoint, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, DEVICE_STATE_ACTIVE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

/// How often to look for programs, loudspeakers and sessions that are new.
const LOOK: Duration = Duration::from_millis(500);
/// How long a read waits for the next sound.
const MOMENT: Duration = Duration::from_millis(10);
/// What Windows keeps for us while we are busy, in 100 ns.
const ROOM: i64 = 10_000_000;
/// The clock of all loudspeakers together, beside the process numbers.
const ALL: u32 = u32::MAX;

fn failed(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{what} ({})", e.message().trim())
}

/// A device that plays. Only this can be opened, only to repeat what it
/// plays, and it is made nowhere but in [`Speaker::of`].
struct Speaker {
    device: IMMDevice,
    id: String,
}

impl Speaker {
    /// An error for anything that records.
    fn of(device: IMMDevice) -> Result<Speaker> {
        let what = failed("Windows does not say what kind of sound device this is");
        // SAFETY: calls on a live COM object; the text is Windows' to free.
        unsafe {
            let flow = device.cast::<IMMEndpoint>().map_err(&what)?.GetDataFlow().map_err(&what)?;
            if flow != eRender {
                return Err("This sound device records and does not play, so Meccha does not open it.".into());
            }
            let text = device.GetId().map_err(&what)?;
            let id = text.to_string().unwrap_or_default();
            CoTaskMemFree(Some(text.0 as *const c_void));
            Ok(Speaker { device, id })
        }
    }

    fn in_use() -> Result<Speaker> {
        // SAFETY: COM is ready on this thread, see `Windows::open`.
        let device = unsafe { devices()?.GetDefaultAudioEndpoint(eRender, eMultimedia) };
        Speaker::of(device.map_err(|_| "This computer has no loudspeaker or headphones that Meccha could listen to".to_string())?)
    }

    fn repeat(&self) -> Result<Tap> {
        let what = failed("Windows did not let Meccha hear what the loudspeaker plays");
        // SAFETY: as above.
        let client = unsafe { self.device.Activate::<IAudioClient>(CLSCTX_ALL, None) }.map_err(what)?;
        Tap::start(client)
    }
}

fn devices() -> Result<IMMDeviceEnumerator> {
    // SAFETY: COM is ready on this thread.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(failed("Windows' sound is not running"))
}

/// Told when Windows has the interface ready.
#[windows_core::implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

/// A `PROPVARIANT` that points to bytes: written out here, so that nobody
/// frees what it points to.
#[repr(C)]
struct Bytes {
    kind: u16,
    reserved: [u16; 3],
    size: u32,
    data: *const c_void,
}

/// VT_BLOB.
const BYTES: u16 = 65;

/// Sound on its way to a loudspeaker, repeated for us.
struct Tap {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: a live COM object.
        let _ = unsafe { self.client.Stop() };
    }
}

impl Tap {
    /// Everything the process `pid` and those it started play.
    fn of_process(pid: u32) -> Result<Tap> {
        let what = failed("Windows did not let Meccha hear this program alone (it can from Windows 10 version 2004 on). Everything the computer plays can still be heard: leave out the program");
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 { ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE } },
        };
        let packed = Bytes { kind: BYTES, reserved: [0; 3], size: std::mem::size_of_val(&params) as u32, data: (&raw const params).cast() };
        let (tx, rx) = sync_channel(1);
        let ready: IActivateAudioInterfaceCompletionHandler = Ready(tx).into();
        // SAFETY: `packed` has the layout of a PROPVARIANT of this kind, and it
        // and `params` outlive the operation, which is over when `rx` says so.
        let client = unsafe {
            let operation = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some((&raw const packed).cast::<PROPVARIANT>()), &ready).map_err(&what)?;
            if rx.recv_timeout(Duration::from_secs(10)).is_err() {
                // It may still read them.
                std::mem::forget((params, packed));
                return Err("Windows did not answer when Meccha asked to hear this program. Try again".into());
            }
            let (mut result, mut found) = (HRESULT(0), None);
            operation.GetActivateResult(&mut result, &mut found).map_err(&what)?;
            result.ok().map_err(&what)?;
            found.ok_or("Windows gave nothing to hear this program with")?.cast::<IAudioClient>().map_err(&what)?
        };
        Tap::start(client)
    }

    fn start(client: IAudioClient) -> Result<Tap> {
        let what = failed("Windows did not let Meccha hear what is played");
        let frame = CHANNELS as u16 * 4;
        // 32-bit floats; Windows converts from whatever the device has.
        let format = WAVEFORMATEX { wFormatTag: 3, nChannels: CHANNELS as u16, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * frame as u32, nBlockAlign: frame, wBitsPerSample: 32, cbSize: 0 };
        // Only ever as a loopback: a device that records refuses this.
        let how = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // SAFETY: a live COM object and a format that outlives the call.
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, how, ROOM, 0, &format, None).map_err(&what)?;
            let capture = client.GetService::<IAudioCaptureClient>().map_err(&what)?;
            client.Start().map_err(&what)?;
            Ok(Tap { client, capture })
        }
    }

    /// What came since the last time. An error: the device is gone.
    fn take(&self, mut hear: impl FnMut(&[f32])) -> windows::core::Result<()> {
        // SAFETY: the buffer is ours between `GetBuffer` and `ReleaseBuffer`
        // and holds `frames` frames of the format we asked for.
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let samples = frames as usize * CHANNELS;
                if frames > 0 {
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        hear(&vec![0.0; samples]);
                    } else {
                        hear(std::slice::from_raw_parts(data.cast::<f32>(), samples));
                    }
                }
                self.capture.ReleaseBuffer(frames)?;
                if frames == 0 {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// The programs with sound open on any loudspeaker: process and whether it
/// plays now.
fn sessions() -> Vec<(u32, bool)> {
    let (mut out, own) = (Vec::new(), std::process::id());
    // SAFETY: calls on live COM objects.
    let mut read = || -> windows::core::Result<()> {
        unsafe {
            let all = devices().map_err(|_| windows::core::Error::empty())?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for n in 0..all.GetCount()? {
                let sessions = all.Item(n)?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
                for k in 0..sessions.GetCount()? {
                    let session = sessions.GetSession(k)?;
                    let playing = session.GetState()? == AudioSessionStateActive;
                    // Hearing opens a session too: ours.
                    if let Some(pid) = session.cast::<IAudioSessionControl2>()?.GetProcessId().ok().filter(|p| *p != own) {
                        out.push((pid, playing));
                    }
                }
            }
        }
        Ok(())
    };
    let _ = read();
    out
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn path_of(pid: u32) -> Option<String> {
    // SAFETY: the handle is closed before returning, the buffer outlives its use.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let done = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(process);
        done.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// What the maker calls the program, from its file.
fn described(path: &str) -> Option<String> {
    let path = wide(path);
    let path = PCWSTR(path.as_ptr());
    // SAFETY: what is asked for lies within `data`, which lives until the end.
    unsafe {
        let size = GetFileVersionInfoSizeW(path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(path, None, size, data.as_mut_ptr() as *mut c_void).ok()?;
        let ask = |what: &str| {
            let what = wide(what);
            let (mut at, mut len) = (std::ptr::null_mut::<c_void>(), 0u32);
            (VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(what.as_ptr()), &mut at, &mut len).as_bool() && len > 0 && !at.is_null()).then_some((at, len))
        };
        let (at, len) = ask("\\VarFileInfo\\Translation")?;
        if len < 4 {
            return None;
        }
        let lang = std::slice::from_raw_parts(at as *const u16, 2);
        let (at, len) = ask(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", lang[0], lang[1]))?;
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(at as *const u16, len as usize));
        Some(text.trim_end_matches('\0').trim().to_string()).filter(|t| !t.is_empty())
    }
}

/// What programs are called, by their files: a file is read only once.
#[derive(Default)]
struct Names(HashMap<u32, (String, Vec<String>)>);

impl Names {
    fn processes(&mut self) -> Vec<Process> {
        let mut all = Vec::new();
        // SAFETY: the entry's size is set and the snapshot is closed.
        unsafe {
            let Ok(shot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return all };
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(shot, &mut entry).is_ok();
            while more {
                let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                let file = String::from_utf16_lossy(&entry.szExeFile[..end]);
                all.push(Process { pid: entry.th32ProcessID, parent: entry.th32ParentProcessID, names: vec![file] });
                more = Process32NextW(shot, &mut entry).is_ok();
            }
            let _ = CloseHandle(shot);
        }
        self.0.retain(|pid, (file, _)| all.iter().any(|p| p.pid == *pid && p.names[0] == *file));
        for p in &mut all {
            let (_, names) = self.0.entry(p.pid).or_insert_with(|| {
                let file = p.names[0].clone();
                let stem = file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(&file).to_string();
                let names = [stem].into_iter().chain(path_of(p.pid).and_then(|path| described(&path))).collect();
                (file, names)
            });
            p.names = names.clone();
        }
        all
    }
}

/// COM on this thread. It is not taken back: threads that hear end soon after.
fn com() {
    // SAFETY: no conditions; that it was there already is no error.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}

pub fn running() -> Result<Vec<Running>> {
    // On a thread of its own: the caller's may have COM in another way.
    std::thread::spawn(|| {
        com();
        let all = Names::default().processes();
        let named = |pid: u32| all.iter().find(|p| p.pid == pid && pid != 0).and_then(|p| p.names.last().cloned());
        sessions().into_iter().filter_map(|(pid, playing)| Some(Running { name: named(pid)?, pid, playing })).collect()
    })
    .join()
    .map_err(|_| "Windows did not list the programs that play".into())
}

pub struct Windows {
    target: Target,
    mixer: Mixer,
    began: Instant,
    looked: Instant,
    names: Names,
    /// By process, or under [`ALL`] what the loudspeaker in use plays.
    taps: HashMap<u32, Tap>,
    speaker: String,
    open: Option<bool>,
}

impl Windows {
    pub fn open(target: &Target) -> Result<Windows> {
        com();
        let now = Instant::now();
        let mut ears = Windows { target: target.clone(), mixer: Mixer::default(), began: now, looked: now, names: Names::default(), taps: HashMap::new(), speaker: String::new(), open: None };
        ears.look()?;
        ears.began = Instant::now();
        Ok(ears)
    }

    /// Opens what belongs to the target and is not open yet, closes the rest.
    fn look(&mut self) -> Result<()> {
        self.looked = Instant::now();
        if self.target == Target::Everything {
            let speaker = Speaker::in_use();
            // Another loudspeaker, or none for the moment.
            if speaker.as_ref().map_or(true, |s| s.id != self.speaker) && self.taps.remove(&ALL).is_some() {
                self.mixer.remove(ALL as u64);
            }
            let first = self.speaker.is_empty();
            if !self.taps.contains_key(&ALL) {
                match speaker.and_then(|s| Ok((s.repeat()?, s.id))) {
                    Ok((tap, id)) => {
                        self.taps.insert(ALL, tap);
                        self.speaker = id;
                    }
                    Err(e) if first => return Err(e),
                    Err(_) => {}
                }
            }
            return Ok(());
        }
        let all = self.names.processes();
        let heads = heads(self.target.name(), self.target.pid(), &all);
        let mixer = &mut self.mixer;
        self.taps.retain(|pid, _| heads.contains(pid) || { mixer.remove(*pid as u64); false });
        for pid in &heads {
            if !self.taps.contains_key(pid) {
                match Tap::of_process(*pid) {
                    Ok(tap) => {
                        self.taps.insert(*pid, tap);
                    }
                    // The first says whether this Windows can do it at all.
                    Err(e) if self.taps.is_empty() && self.open.is_none() => return Err(e),
                    Err(_) => {}
                }
            }
        }
        self.open = Some(sessions().iter().any(|(pid, _)| under(*pid, &heads, &all)));
        Ok(())
    }
}

impl Played for Windows {
    fn read(&mut self) -> Result<Vec<f32>> {
        std::thread::sleep(MOMENT);
        let mut gone = Vec::new();
        for (key, tap) in &self.taps {
            let (mixer, began) = (&mut self.mixer, self.began);
            if tap.take(|sound| mixer.add(*key as u64, RATE, CHANNELS, sound, began.elapsed())).is_err() {
                gone.push(*key);
            }
        }
        for key in gone {
            self.taps.remove(&key);
            self.mixer.remove(key as u64);
        }
        if self.looked.elapsed() >= LOOK {
            self.look()?;
        }
        Ok(self.mixer.take(self.began.elapsed()))
    }

    fn open(&self) -> Option<bool> {
        self.open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_packed_form_is_that_of_windows() {
        assert_eq!(std::mem::size_of::<Bytes>(), std::mem::size_of::<PROPVARIANT>());
        assert_eq!(std::mem::offset_of!(Bytes, data), if cfg!(target_pointer_width = "64") { 16 } else { 12 });
    }

    /// Every device that plays passes; one that records would not. Where the
    /// machine has devices of both kinds, both are tried.
    #[test]
    fn only_devices_that_play_can_be_opened() {
        com();
        let Ok(devices) = devices() else { return println!("no sound service here") };
        // 0 plays, 1 records: Windows' own numbers, named nowhere in the code.
        for (kind, plays) in [(eRender, true), (windows::Win32::Media::Audio::EDataFlow(1), false)] {
            let Ok(all) = (unsafe { devices.EnumAudioEndpoints(kind, DEVICE_STATE_ACTIVE) }) else { continue };
            let count = unsafe { all.GetCount() }.unwrap_or(0);
            println!("{count} devices that {}", if plays { "play" } else { "record" });
            for n in 0..count {
                let device = unsafe { all.Item(n) }.unwrap();
                assert_eq!(Speaker::of(device).is_ok(), plays);
            }
        }
    }

    #[test]
    fn processes_are_known_by_file_and_by_description() {
        let all = Names::default().processes();
        let own = all.iter().find(|p| p.pid == std::process::id()).unwrap();
        assert!(own.names[0].starts_with("meccha_ears"), "{own:?}");
        assert!(all.iter().any(|p| p.names.len() > 1), "some have a description");
    }
}
