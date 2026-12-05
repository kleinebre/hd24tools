use std::ffi::{CStr, CString};
use std::fmt;
#[cfg(jack)]
use std::mem::MaybeUninit;
use std::mem::transmute_copy;
use std::os::raw::{c_char, c_int, c_ulong, c_void};
use std::slice;
#[cfg(jack)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const AUDIO_FRAMES_PER_BUFFER: usize = 512;

pub(crate) const PORTAUDIO_INPUT_CHANNELS: usize = 2;

/// Number of JACK dry-track and monitor port pairs.
#[cfg(jack)]
pub const JACK_TRACK_PORTS: usize = 24;
/// Number of JACK master output ports.
#[cfg(jack)]
pub const JACK_MASTER_PORTS: usize = 2;
/// Total number of JACK output ports.
#[cfg(jack)]
pub const JACK_OUTPUT_COUNT: usize = JACK_TRACK_PORTS + JACK_MASTER_PORTS;
#[cfg(jack)]
const JACK_INPUT_FLAG: c_ulong = 0x1;
#[cfg(jack)]
const JACK_OUTPUT_FLAG: c_ulong = 0x2;
#[cfg(jack)]
pub(crate) const JACK_TRANSPORT_STOPPED: c_int = 0;
#[cfg(jack)]
const JACK_AUDIO_TYPE: &str = "32 bit float mono audio";
#[cfg(jack)]
const JACK_LIBRARY_NAMES: [&str; 5] = [
    "libjack.so",
    "libjack.so.0",
    "libjack.so.2",
    "libjack.dylib",
    "jack.dll",
];

const PA_NO_ERROR: c_int = 0;
const PA_CONTINUE: c_int = 0;
const PA_ABORT: c_int = 1;
const PA_FLOAT_32: c_ulong = 1;
const LIBRARY_NAMES: [&str; 4] = [
    "libportaudio.so.2",
    "libportaudio.so",
    "libportaudio.dylib",
    "portaudio.dll",
];

#[cfg(unix)]
mod dynamic_library {
    use std::ffi::{CStr, c_void};

    pub(crate) type Handle = *mut c_void;

    pub(crate) fn open(name: &CStr) -> Option<Handle> {
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY) };
        (!handle.is_null()).then_some(handle)
    }

    pub(crate) unsafe fn symbol(handle: Handle, name: &CStr) -> Option<*mut c_void> {
        let pointer = unsafe { libc::dlsym(handle, name.as_ptr()) };
        (!pointer.is_null()).then_some(pointer)
    }

    pub(crate) unsafe fn close(handle: Handle) {
        unsafe { libc::dlclose(handle) };
    }
}

#[cfg(windows)]
mod dynamic_library {
    use std::ffi::{CStr, c_int, c_void};
    use std::os::raw::c_char;

    pub(crate) type Handle = *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "LoadLibraryA"]
        fn load_library_a(lpfilename: *const c_char) -> Handle;
        #[link_name = "GetProcAddress"]
        fn get_proc_address(hmodule: Handle, lpprocname: *const c_char) -> *mut c_void;
        #[link_name = "FreeLibrary"]
        fn free_library(hmodule: Handle) -> c_int;
    }

    pub(crate) fn open(name: &CStr) -> Option<Handle> {
        let handle = unsafe { load_library_a(name.as_ptr()) };
        (!handle.is_null()).then_some(handle)
    }

    pub(crate) unsafe fn symbol(handle: Handle, name: &CStr) -> Option<*mut c_void> {
        let pointer = unsafe { get_proc_address(handle, name.as_ptr()) };
        (!pointer.is_null()).then_some(pointer)
    }

    pub(crate) unsafe fn close(handle: Handle) {
        let _ = unsafe { free_library(handle) };
    }
}

#[cfg(not(any(unix, windows)))]
mod dynamic_library {
    use std::ffi::{CStr, c_void};

    pub(crate) type Handle = *mut c_void;

    pub(crate) fn open(_name: &CStr) -> Option<Handle> {
        None
    }

    pub(crate) unsafe fn symbol(_handle: Handle, _name: &CStr) -> Option<*mut c_void> {
        None
    }

    pub(crate) unsafe fn close(_handle: Handle) {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioBackendError {
    Unavailable,
    AlreadyRunning,
    NotRunning,
    LockPoisoned,
    Failed(String),
}

impl fmt::Display for AudioBackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => write!(f, "audio backend is unavailable"),
            Self::AlreadyRunning => write!(f, "audio backend is already running"),
            Self::NotRunning => write!(f, "audio backend is not running"),
            Self::LockPoisoned => write!(f, "audio source lock is poisoned"),
            Self::Failed(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for AudioBackendError {}

/// Per-callback JACK transport and input state.
#[cfg(jack)]
pub struct JackRenderRequest<'a> {
    /// Number of frames in the callback.
    pub frames: usize,
    /// Current JACK transport frame.
    pub transport_frame: u32,
    /// Whether JACK transport is rolling.
    pub playing: bool,
    /// Whether all-input monitoring is active.
    pub all_input: bool,
    /// One input buffer per monitor port.
    pub inputs: &'a [&'a [f32]],
}

pub trait AudioSource: Send {
    fn render(&mut self, frames: usize, output: &mut [f32]) -> usize;

    /// Render one callback with interleaved stereo input frames.
    fn render_with_input(&mut self, frames: usize, _input: &[f32], output: &mut [f32]) -> usize {
        self.render(frames, output)
    }

    /// Report the round-trip backend latency, in frames, so capture can be
    /// written back to the timecode that was actually played.
    fn set_capture_latency_wamples(&mut self, _wamples: u32) {}

    /// Report whether all-input monitoring is active.
    #[cfg(jack)]
    fn all_input(&self) -> bool {
        false
    }

    /// Render one JACK callback into one buffer per output port.
    #[cfg(jack)]
    fn render_jack(&mut self, request: &JackRenderRequest, outputs: &mut [&mut [f32]]) -> usize {
        let frames = request
            .frames
            .min(outputs.first().map_or(0, |buffer| buffer.len()));
        for buffer in outputs.iter_mut() {
            buffer.fill(0.0);
        }
        let mut stereo = vec![0.0; frames.saturating_mul(2)];
        let rendered = self.render(frames, &mut stereo);
        for frame in 0..rendered {
            let left = stereo.get(frame * 2).copied().unwrap_or(0.0);
            let right = stereo.get(frame * 2 + 1).copied().unwrap_or(0.0);
            set_channel(outputs, 0, frame, left);
            set_channel(outputs, 1, frame, right);
            set_channel(outputs, JACK_TRACK_PORTS, frame, left);
            set_channel(outputs, JACK_TRACK_PORTS + 1, frame, right);
        }
        rendered
    }
}

#[cfg(jack)]
fn set_channel(channels: &mut [&mut [f32]], channel: usize, frame: usize, value: f32) {
    if let Some(buffer) = channels.get_mut(channel)
        && let Some(sample) = buffer.get_mut(frame)
    {
        *sample = value;
    }
}

pub trait AudioBackend: Send {
    fn name(&self) -> &'static str;

    fn start(
        &mut self,
        sample_rate: u32,
        source: Arc<Mutex<dyn AudioSource>>,
    ) -> Result<(), AudioBackendError>;

    fn stop(&mut self) -> Result<(), AudioBackendError>;

    fn is_running(&self) -> bool;

    fn sample_rate(&self) -> Option<u32> {
        None
    }

    fn set_transport(&mut self, _playing: bool) -> Result<(), AudioBackendError> {
        Ok(())
    }

    fn locate(&mut self, _frame: u32) -> Result<(), AudioBackendError> {
        Ok(())
    }

    fn render(&mut self, _output: &mut [f32]) -> Result<(), AudioBackendError> {
        Ok(())
    }
}

pub struct NullAudioBackend {
    source: Option<Arc<Mutex<dyn AudioSource>>>,
    running: bool,
}

impl NullAudioBackend {
    pub fn new() -> Self {
        Self {
            source: None,
            running: false,
        }
    }
}

impl Default for NullAudioBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for NullAudioBackend {
    fn name(&self) -> &'static str {
        "null"
    }

    fn start(
        &mut self,
        _sample_rate: u32,
        source: Arc<Mutex<dyn AudioSource>>,
    ) -> Result<(), AudioBackendError> {
        if self.running {
            return Err(AudioBackendError::AlreadyRunning);
        }
        self.source = Some(source);
        self.running = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioBackendError> {
        if !self.running {
            return Err(AudioBackendError::NotRunning);
        }
        self.source = None;
        self.running = false;
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.running
    }

    fn render(&mut self, output: &mut [f32]) -> Result<(), AudioBackendError> {
        if !self.running {
            return Err(AudioBackendError::NotRunning);
        }
        let Some(source) = &self.source else {
            return Err(AudioBackendError::NotRunning);
        };
        let mut source = source.lock().map_err(|_| AudioBackendError::LockPoisoned)?;
        source.render(output.len() / 2, output);
        Ok(())
    }
}

type StreamCallback = unsafe extern "C" fn(
    *const c_void,
    *mut c_void,
    c_ulong,
    *const c_void,
    c_ulong,
    *mut c_void,
) -> c_int;

#[repr(C)]
struct PaStreamInfo {
    struct_version: c_int,
    input_latency: f64,
    output_latency: f64,
    sample_rate: f64,
}

fn latency_wamples(input_latency: f64, output_latency: f64, rate: f64) -> u32 {
    if !input_latency.is_finite() || !output_latency.is_finite() || !rate.is_finite() || rate <= 0.0
    {
        return 0;
    }
    let frames = ((input_latency.max(0.0) + output_latency.max(0.0)) * rate).round();
    if frames <= 0.0 {
        return 0;
    }
    frames.min(f64::from(u32::MAX)) as u32
}

#[derive(Clone, Copy)]
struct PortAudioApi {
    initialize: unsafe extern "C" fn() -> c_int,
    terminate: unsafe extern "C" fn() -> c_int,
    open_default_stream: unsafe extern "C" fn(
        *mut *mut c_void,
        c_int,
        c_int,
        c_ulong,
        f64,
        c_ulong,
        Option<StreamCallback>,
        *mut c_void,
    ) -> c_int,
    start_stream: unsafe extern "C" fn(*mut c_void) -> c_int,
    stop_stream: unsafe extern "C" fn(*mut c_void) -> c_int,
    close_stream: unsafe extern "C" fn(*mut c_void) -> c_int,
    get_stream_info: unsafe extern "C" fn(*mut c_void) -> *const PaStreamInfo,
    error_text: unsafe extern "C" fn(c_int) -> *const c_char,
}

pub struct PortAudioBackend {
    api: Option<PortAudioApi>,
    library: Option<*mut c_void>,
    stream: Option<*mut c_void>,
    user_data: Option<*mut c_void>,
    initialized: bool,
    running: bool,
    sample_rate: Option<u32>,
}

unsafe impl Send for PortAudioBackend {}

impl PortAudioBackend {
    pub fn new() -> Self {
        Self {
            api: None,
            library: None,
            stream: None,
            user_data: None,
            initialized: false,
            running: false,
            sample_rate: None,
        }
    }

    fn load(&mut self) -> Result<(), AudioBackendError> {
        if self.api.is_some() {
            return Ok(());
        }
        for name in LIBRARY_NAMES {
            let Ok(library_name) = CString::new(name) else {
                continue;
            };
            let Some(handle) = dynamic_library::open(&library_name) else {
                continue;
            };
            match unsafe { Self::read_api(handle) } {
                Ok(api) => {
                    self.api = Some(api);
                    self.library = Some(handle);
                    return Ok(());
                }
                Err(error) => {
                    unsafe { dynamic_library::close(handle) };
                    return Err(error);
                }
            }
        }
        Err(AudioBackendError::Unavailable)
    }

    unsafe fn read_api(handle: *mut c_void) -> Result<PortAudioApi, AudioBackendError> {
        Ok(PortAudioApi {
            initialize: unsafe { symbol(handle, "Pa_Initialize")? },
            terminate: unsafe { symbol(handle, "Pa_Terminate")? },
            open_default_stream: unsafe { symbol(handle, "Pa_OpenDefaultStream")? },
            start_stream: unsafe { symbol(handle, "Pa_StartStream")? },
            stop_stream: unsafe { symbol(handle, "Pa_StopStream")? },
            close_stream: unsafe { symbol(handle, "Pa_CloseStream")? },
            get_stream_info: unsafe { symbol(handle, "Pa_GetStreamInfo")? },
            error_text: unsafe { symbol(handle, "Pa_GetErrorText")? },
        })
    }

    fn api(&self) -> Result<PortAudioApi, AudioBackendError> {
        self.api.ok_or(AudioBackendError::Unavailable)
    }

    fn error_text(&self, code: c_int) -> String {
        let Some(api) = self.api else {
            return format!("PortAudio error {code}");
        };
        let pointer = unsafe { (api.error_text)(code) };
        if pointer.is_null() {
            return format!("PortAudio error {code}");
        }
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, code: c_int, action: &str) -> Result<(), AudioBackendError> {
        if code == PA_NO_ERROR {
            return Ok(());
        }
        Err(AudioBackendError::Failed(format!(
            "{action}: {}",
            self.error_text(code)
        )))
    }

    fn close_stream(&mut self) -> Result<(), AudioBackendError> {
        let api = self.api()?;
        let Some(stream) = self.stream.take() else {
            self.drop_user_data();
            return Ok(());
        };
        let stopped = unsafe { (api.stop_stream)(stream) };
        let closed = unsafe { (api.close_stream)(stream) };
        self.drop_user_data();
        self.running = false;
        self.check(stopped, "stopping PortAudio stream")?;
        self.check(closed, "closing PortAudio stream")
    }

    fn drop_user_data(&mut self) {
        if let Some(user_data) = self.user_data.take() {
            unsafe {
                drop(Box::from_raw(
                    user_data.cast::<Arc<Mutex<dyn AudioSource>>>(),
                ))
            };
        }
    }

    fn apply_stream_latency(&self, fallback_rate: u32) {
        let Some(stream) = self.stream else {
            return;
        };
        let Ok(api) = self.api() else {
            return;
        };
        let info = unsafe { (api.get_stream_info)(stream) };
        if info.is_null() {
            return;
        }
        let info = unsafe { &*info };
        let _ = info.struct_version;
        let rate = if info.sample_rate > 0.0 {
            info.sample_rate
        } else {
            f64::from(fallback_rate)
        };
        let wamples = latency_wamples(info.input_latency, info.output_latency, rate);
        let Some(user_data) = self.user_data else {
            return;
        };
        let source = unsafe { &*user_data.cast::<Arc<Mutex<dyn AudioSource>>>() };
        if let Ok(mut source) = source.lock() {
            source.set_capture_latency_wamples(wamples);
        }
    }

    fn shutdown(&mut self) -> Result<(), AudioBackendError> {
        if let Some(api) = self.api
            && self.initialized
        {
            let code = unsafe { (api.terminate)() };
            self.initialized = false;
            self.check(code, "terminating PortAudio")?;
        }
        if let Some(library) = self.library.take() {
            unsafe { dynamic_library::close(library) };
            self.api = None;
        }
        Ok(())
    }

    unsafe extern "C" fn stream_callback(
        input: *const c_void,
        output: *mut c_void,
        frames: c_ulong,
        _time: *const c_void,
        _flags: c_ulong,
        user_data: *mut c_void,
    ) -> c_int {
        if output.is_null() || user_data.is_null() {
            return PA_ABORT;
        }
        let Some(frame_count) = usize::try_from(frames).ok() else {
            return PA_ABORT;
        };
        let Some(sample_count) = frame_count.checked_mul(2) else {
            return PA_ABORT;
        };
        let Some(input_sample_count) = frame_count.checked_mul(PORTAUDIO_INPUT_CHANNELS) else {
            return PA_ABORT;
        };
        let silent_input: Vec<f32>;
        let input_frames: &[f32] = if input.is_null() {
            silent_input = vec![0.0; input_sample_count];
            &silent_input
        } else {
            unsafe { slice::from_raw_parts(input.cast::<f32>(), input_sample_count) }
        };
        let output_frames =
            unsafe { slice::from_raw_parts_mut(output.cast::<f32>(), sample_count) };
        let source = unsafe { &*user_data.cast::<Arc<Mutex<dyn AudioSource>>>() };
        match source.try_lock() {
            Ok(mut source) => {
                source.render_with_input(frame_count, input_frames, output_frames);
            }
            Err(_) => output_frames.fill(0.0),
        }
        PA_CONTINUE
    }
}

impl Default for PortAudioBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for PortAudioBackend {
    fn name(&self) -> &'static str {
        "portaudio"
    }

    fn start(
        &mut self,
        sample_rate: u32,
        source: Arc<Mutex<dyn AudioSource>>,
    ) -> Result<(), AudioBackendError> {
        if self.running {
            return Err(AudioBackendError::AlreadyRunning);
        }
        self.load()?;
        let api = self.api()?;
        if !self.initialized {
            let code = unsafe { (api.initialize)() };
            self.check(code, "initializing PortAudio")?;
            self.initialized = true;
        }

        let user_data = Box::into_raw(Box::new(source)).cast::<c_void>();
        let mut stream: *mut c_void = std::ptr::null_mut();
        let code = unsafe {
            (api.open_default_stream)(
                &mut stream,
                PORTAUDIO_INPUT_CHANNELS as c_int,
                2,
                PA_FLOAT_32,
                f64::from(sample_rate),
                AUDIO_FRAMES_PER_BUFFER as c_ulong,
                Some(Self::stream_callback),
                user_data,
            )
        };
        if code != PA_NO_ERROR {
            unsafe {
                drop(Box::from_raw(
                    user_data.cast::<Arc<Mutex<dyn AudioSource>>>(),
                ))
            };
            let error = AudioBackendError::Failed(format!(
                "opening PortAudio stream: {}",
                self.error_text(code)
            ));
            let _ = self.shutdown();
            return Err(error);
        }
        self.stream = Some(stream);
        self.user_data = Some(user_data);

        let code = unsafe { (api.start_stream)(stream) };
        if let Err(error) = self.check(code, "starting PortAudio stream") {
            let _ = self.close_stream();
            return Err(error);
        }
        self.running = true;
        self.sample_rate = Some(sample_rate);
        self.apply_stream_latency(sample_rate);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioBackendError> {
        if !self.running {
            return Err(AudioBackendError::NotRunning);
        }
        self.close_stream()
    }

    fn is_running(&self) -> bool {
        self.running
    }

    fn sample_rate(&self) -> Option<u32> {
        self.sample_rate
    }
}

impl Drop for PortAudioBackend {
    fn drop(&mut self) {
        if self.running {
            let _ = self.close_stream();
        }
        let _ = self.shutdown();
    }
}

#[cfg(jack)]
type JackClient = *mut c_void;
#[cfg(jack)]
type JackPort = *mut c_void;
#[cfg(jack)]
type JackProcessCallback = unsafe extern "C" fn(u32, *mut c_void) -> c_int;

#[cfg(jack)]
const JACK_NO_START_SERVER: i32 = 1;
#[cfg(jack)]
const JACK_CAPTURE_LATENCY: c_int = 0;
#[cfg(jack)]
const JACK_PLAYBACK_LATENCY: c_int = 1;

#[cfg(jack)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct JackLatencyRange {
    min: u32,
    max: u32,
}

#[cfg(jack)]
type JackClientOpen = unsafe extern "C" fn(*const c_char, i32, *mut i32) -> JackClient;
#[cfg(jack)]
type JackTransportControl = unsafe extern "C" fn(JackClient);

#[cfg(jack)]
#[derive(Clone, Copy)]
struct JackApi {
    client_new: unsafe extern "C" fn(*const c_char) -> JackClient,
    client_open: Option<JackClientOpen>,
    client_close: unsafe extern "C" fn(JackClient) -> c_int,
    set_process_callback:
        unsafe extern "C" fn(JackClient, Option<JackProcessCallback>, *mut c_void) -> c_int,
    on_shutdown: unsafe extern "C" fn(JackClient, unsafe extern "C" fn(*mut c_void), *mut c_void),
    sample_rate: unsafe extern "C" fn(JackClient) -> u32,
    port_register: unsafe extern "C" fn(
        JackClient,
        *const c_char,
        *const c_char,
        c_ulong,
        c_ulong,
    ) -> JackPort,
    port_get_buffer: unsafe extern "C" fn(JackPort, u32) -> *mut c_void,
    port_latency_range: Option<unsafe extern "C" fn(JackPort, c_int, *mut JackLatencyRange)>,
    activate: unsafe extern "C" fn(JackClient) -> c_int,
    deactivate: unsafe extern "C" fn(JackClient) -> c_int,
    transport_query: unsafe extern "C" fn(JackClient, *mut c_void) -> c_int,
    current_frame: unsafe extern "C" fn(JackClient) -> u32,
    transport_start: JackTransportControl,
    transport_stop: JackTransportControl,
    transport_locate: unsafe extern "C" fn(JackClient, u32) -> c_int,
}

#[cfg(jack)]
struct JackUserData {
    api: JackApi,
    client: JackClient,
    outputs: Vec<JackPort>,
    inputs: Vec<JackPort>,
    source: Arc<Mutex<dyn AudioSource>>,
    alive: Arc<AtomicBool>,
}

/// JACK backend exposing dry tracks, monitor inputs and stereo master output.
#[cfg(jack)]
pub struct JackBackend {
    api: Option<JackApi>,
    library: Option<*mut c_void>,
    library_names: &'static [&'static str],
    client: Option<JackClient>,
    user_data: Option<*mut c_void>,
    alive: Arc<AtomicBool>,
    running: bool,
}

#[cfg(jack)]
unsafe impl Send for JackBackend {}

#[cfg(jack)]
impl JackBackend {
    pub fn new() -> Self {
        Self {
            api: None,
            library: None,
            library_names: &JACK_LIBRARY_NAMES,
            client: None,
            user_data: None,
            alive: Arc::new(AtomicBool::new(false)),
            running: false,
        }
    }

    #[cfg(test)]
    fn with_library_names(library_names: &'static [&'static str]) -> Self {
        let mut backend = Self::new();
        backend.library_names = library_names;
        backend
    }

    #[cfg(test)]
    fn with_test_api(api: JackApi) -> Self {
        let mut backend = Self::new();
        backend.api = Some(api);
        backend
    }

    fn load(&mut self) -> Result<(), AudioBackendError> {
        if self.api.is_some() {
            return Ok(());
        }
        for name in self.library_names {
            let Ok(library_name) = CString::new(*name) else {
                continue;
            };
            let Some(handle) = dynamic_library::open(&library_name) else {
                continue;
            };
            match unsafe { Self::read_api(handle) } {
                Ok(api) => {
                    self.api = Some(api);
                    self.library = Some(handle);
                    return Ok(());
                }
                Err(error) => {
                    unsafe { dynamic_library::close(handle) };
                    return Err(error);
                }
            }
        }
        Err(AudioBackendError::Unavailable)
    }

    unsafe fn read_api(handle: *mut c_void) -> Result<JackApi, AudioBackendError> {
        Ok(JackApi {
            client_new: unsafe { symbol(handle, "jack_client_new")? },
            client_open: unsafe { symbol(handle, "jack_client_open") }.ok(),
            client_close: unsafe { symbol(handle, "jack_client_close")? },
            set_process_callback: unsafe { symbol(handle, "jack_set_process_callback")? },
            on_shutdown: unsafe { symbol(handle, "jack_on_shutdown")? },
            sample_rate: unsafe { symbol(handle, "jack_get_sample_rate")? },
            port_register: unsafe { symbol(handle, "jack_port_register")? },
            port_get_buffer: unsafe { symbol(handle, "jack_port_get_buffer")? },
            port_latency_range: unsafe { symbol(handle, "jack_port_get_latency_range") }.ok(),
            activate: unsafe { symbol(handle, "jack_activate")? },
            deactivate: unsafe { symbol(handle, "jack_deactivate")? },
            transport_query: unsafe { symbol(handle, "jack_transport_query")? },
            current_frame: unsafe { symbol(handle, "jack_get_current_transport_frame")? },
            transport_start: unsafe { symbol(handle, "jack_transport_start")? },
            transport_stop: unsafe { symbol(handle, "jack_transport_stop")? },
            transport_locate: unsafe { symbol(handle, "jack_transport_locate")? },
        })
    }

    fn api(&self) -> Result<JackApi, AudioBackendError> {
        self.api.ok_or(AudioBackendError::Unavailable)
    }

    fn disconnected_error() -> AudioBackendError {
        AudioBackendError::Failed("JACK server disconnected".to_owned())
    }

    fn open_client(api: JackApi, name: &CString) -> JackClient {
        let Some(client_open) = api.client_open else {
            return unsafe { (api.client_new)(name.as_ptr()) };
        };
        let mut status = 0;
        let client = unsafe { (client_open)(name.as_ptr(), JACK_NO_START_SERVER, &mut status) };
        if client.is_null() || status != 0 {
            return std::ptr::null_mut();
        }
        client
    }

    pub fn is_available(&mut self) -> bool {
        if self.load().is_err() {
            return false;
        }
        let Ok(api) = self.api() else {
            return false;
        };
        let Ok(name) = CString::new("HD24connect-probe") else {
            return false;
        };
        let client = Self::open_client(api, &name);
        if client.is_null() {
            return false;
        }
        let _ = unsafe { (api.client_close)(client) };
        true
    }

    fn init_client(&mut self) -> Result<(), AudioBackendError> {
        let api = self.api()?;
        let client = self.client.ok_or(AudioBackendError::Unavailable)?;
        let user_data = self.user_data.ok_or(AudioBackendError::Unavailable)?;
        let code =
            unsafe { (api.set_process_callback)(client, Some(Self::process_callback), user_data) };
        if code != 0 {
            return Err(AudioBackendError::Failed(
                "setting JACK process callback".to_owned(),
            ));
        }
        unsafe {
            (api.on_shutdown)(client, Self::shutdown_callback, user_data);
        }
        let (outputs, inputs) = Self::register_ports(api, client)?;
        let user = unsafe { &mut *user_data.cast::<JackUserData>() };
        user.outputs = outputs;
        user.inputs = inputs;
        Ok(())
    }

    fn register_ports(
        api: JackApi,
        client: JackClient,
    ) -> Result<(Vec<JackPort>, Vec<JackPort>), AudioBackendError> {
        let mut outputs = Vec::with_capacity(JACK_OUTPUT_COUNT);
        let mut inputs = Vec::with_capacity(JACK_TRACK_PORTS);
        for track in 1..=JACK_TRACK_PORTS {
            outputs.push(Self::register_port(
                api,
                client,
                &format!("output{track}"),
                JACK_OUTPUT_FLAG,
            )?);
            inputs.push(Self::register_port(
                api,
                client,
                &format!("input{track}"),
                JACK_INPUT_FLAG,
            )?);
        }
        outputs.push(Self::register_port(
            api,
            client,
            "master_out_L",
            JACK_OUTPUT_FLAG,
        )?);
        outputs.push(Self::register_port(
            api,
            client,
            "master_out_R",
            JACK_OUTPUT_FLAG,
        )?);
        Ok((outputs, inputs))
    }

    fn register_port(
        api: JackApi,
        client: JackClient,
        name: &str,
        flag: c_ulong,
    ) -> Result<JackPort, AudioBackendError> {
        let name = CString::new(name)
            .map_err(|_| AudioBackendError::Failed("invalid JACK port name".to_owned()))?;
        let port_type = CString::new(JACK_AUDIO_TYPE)
            .map_err(|_| AudioBackendError::Failed("invalid JACK port type".to_owned()))?;
        let port =
            unsafe { (api.port_register)(client, name.as_ptr(), port_type.as_ptr(), flag, 0) };
        if port.is_null() {
            return Err(AudioBackendError::Failed(format!(
                "registering JACK port {}",
                name.to_string_lossy()
            )));
        }
        Ok(port)
    }

    fn close_client(&mut self) -> Result<(), AudioBackendError> {
        let api = self.api()?;
        let Some(client) = self.client.take() else {
            return Ok(());
        };
        let code = unsafe { (api.client_close)(client) };
        if code == 0 {
            Ok(())
        } else {
            Err(AudioBackendError::Failed("closing JACK client".to_owned()))
        }
    }

    fn drop_user_data(&mut self) {
        if let Some(user_data) = self.user_data.take() {
            unsafe {
                drop(Box::from_raw(user_data.cast::<JackUserData>()));
            }
        }
    }

    fn finish_stop(&mut self) {
        self.alive.store(false, Ordering::Release);
        self.client = None;
        self.drop_user_data();
        self.running = false;
        let _ = self.shutdown();
    }

    fn shutdown(&mut self) -> Result<(), AudioBackendError> {
        if let Some(library) = self.library.take() {
            unsafe { dynamic_library::close(library) };
            self.api = None;
        }
        Ok(())
    }

    fn fail_start(&mut self, error: AudioBackendError) -> AudioBackendError {
        self.alive.store(false, Ordering::Release);
        let _ = self.close_client();
        self.drop_user_data();
        let _ = self.shutdown();
        error
    }

    unsafe extern "C" fn shutdown_callback(arg: *mut c_void) {
        if arg.is_null() {
            return;
        }
        let user = unsafe { &*arg.cast::<JackUserData>() };
        user.alive.store(false, Ordering::Release);
    }

    unsafe extern "C" fn process_callback(frames: u32, arg: *mut c_void) -> c_int {
        if arg.is_null() {
            return 0;
        }
        let user = unsafe { &*arg.cast::<JackUserData>() };
        if !user.alive.load(Ordering::Acquire) {
            return 0;
        }
        let Ok(frame_count) = usize::try_from(frames) else {
            return 0;
        };
        let mut position = MaybeUninit::<[u64; 64]>::zeroed();
        let state = unsafe {
            (user.api.transport_query)(user.client, position.as_mut_ptr().cast::<c_void>())
        };
        let playing = state != JACK_TRANSPORT_STOPPED;
        let transport_frame = if playing {
            unsafe { (user.api.current_frame)(user.client) }
        } else {
            0
        };
        let all_input = user.source.lock().is_ok_and(|source| source.all_input());
        let mut outputs = Vec::with_capacity(JACK_OUTPUT_COUNT);
        let mut inputs = Vec::with_capacity(JACK_TRACK_PORTS);
        for &port in &user.outputs {
            let pointer = unsafe { (user.api.port_get_buffer)(port, frames) };
            if pointer.is_null() {
                silence_buffers(&mut outputs);
                return 0;
            }
            outputs.push(unsafe { slice::from_raw_parts_mut(pointer.cast::<f32>(), frame_count) });
        }
        for &port in &user.inputs {
            let pointer = unsafe { (user.api.port_get_buffer)(port, frames) };
            if pointer.is_null() {
                silence_buffers(&mut outputs);
                return 0;
            }
            inputs.push(unsafe { slice::from_raw_parts(pointer.cast::<f32>(), frame_count) });
        }
        let request = JackRenderRequest {
            frames: frame_count,
            transport_frame,
            playing,
            all_input,
            inputs: &inputs,
        };
        let latency = jack_latency_wamples(user.api, &user.inputs, &user.outputs);
        match user.source.try_lock() {
            Ok(mut source) => {
                source.set_capture_latency_wamples(latency);
                source.render_jack(&request, &mut outputs);
            }
            Err(_) => silence_buffers(&mut outputs),
        }
        0
    }
}

#[cfg(jack)]
fn jack_latency_wamples(api: JackApi, inputs: &[JackPort], outputs: &[JackPort]) -> u32 {
    let Some(query) = api.port_latency_range else {
        return 0;
    };
    let mut input_latency = 0u32;
    for &port in inputs {
        let mut range = JackLatencyRange::default();
        unsafe { query(port, JACK_CAPTURE_LATENCY, &mut range) };
        input_latency = input_latency.max(range.max);
    }
    let mut output_latency = 0u32;
    for &port in outputs {
        let mut range = JackLatencyRange::default();
        unsafe { query(port, JACK_PLAYBACK_LATENCY, &mut range) };
        output_latency = output_latency.max(range.max);
    }
    input_latency.saturating_add(output_latency)
}

#[cfg(jack)]
fn silence_buffers(buffers: &mut [&mut [f32]]) {
    for buffer in buffers {
        buffer.fill(0.0);
    }
}

#[cfg(jack)]
impl Default for JackBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(jack)]
impl AudioBackend for JackBackend {
    fn name(&self) -> &'static str {
        "jack"
    }

    fn start(
        &mut self,
        sample_rate: u32,
        source: Arc<Mutex<dyn AudioSource>>,
    ) -> Result<(), AudioBackendError> {
        if self.running {
            return Err(AudioBackendError::AlreadyRunning);
        }
        self.load()?;
        let api = self.api()?;
        let name = CString::new("HD24connect")
            .map_err(|_| AudioBackendError::Failed("invalid JACK client name".to_owned()))?;
        let client = Self::open_client(api, &name);
        if client.is_null() {
            return Err(AudioBackendError::Unavailable);
        }
        self.client = Some(client);
        self.alive.store(true, Ordering::Release);
        let user_data = Box::into_raw(Box::new(JackUserData {
            api,
            client,
            outputs: Vec::new(),
            inputs: Vec::new(),
            source,
            alive: self.alive.clone(),
        }))
        .cast::<c_void>();
        self.user_data = Some(user_data);
        if let Err(error) = self.init_client() {
            return Err(self.fail_start(error));
        }
        let rate = unsafe { (api.sample_rate)(client) };
        if sample_rate != 0 && rate != 0 && rate != sample_rate {
            let error = AudioBackendError::Failed(format!(
                "JACK sample rate {rate} does not match requested {sample_rate}"
            ));
            return Err(self.fail_start(error));
        }
        let code = unsafe { (api.activate)(client) };
        if code != 0 {
            return Err(self.fail_start(AudioBackendError::Failed(
                "activating JACK client".to_owned(),
            )));
        }
        self.running = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioBackendError> {
        if !self.running {
            return Err(AudioBackendError::NotRunning);
        }
        if !self.alive.load(Ordering::Acquire) {
            self.finish_stop();
            return Ok(());
        }
        let api = self.api()?;
        let Some(client) = self.client else {
            self.finish_stop();
            return Err(AudioBackendError::NotRunning);
        };
        let deactivated = unsafe { (api.deactivate)(client) };
        let closed = self.close_client();
        self.finish_stop();
        if deactivated != 0 {
            return Err(AudioBackendError::Failed(
                "deactivating JACK client".to_owned(),
            ));
        }
        closed
    }

    fn is_running(&self) -> bool {
        self.running && self.alive.load(Ordering::Acquire)
    }

    fn sample_rate(&self) -> Option<u32> {
        let api = self.api.as_ref()?;
        let client = self.client?;
        let rate = unsafe { (api.sample_rate)(client) };
        (rate != 0).then_some(rate)
    }

    fn set_transport(&mut self, playing: bool) -> Result<(), AudioBackendError> {
        if !self.running {
            return Err(AudioBackendError::NotRunning);
        }
        if !self.alive.load(Ordering::Acquire) {
            return Err(Self::disconnected_error());
        }
        let api = self.api()?;
        let client = self.client.ok_or(AudioBackendError::NotRunning)?;
        let control = if playing {
            api.transport_start
        } else {
            api.transport_stop
        };
        unsafe { control(client) };
        Ok(())
    }

    fn locate(&mut self, frame: u32) -> Result<(), AudioBackendError> {
        if !self.running {
            return Err(AudioBackendError::NotRunning);
        }
        if !self.alive.load(Ordering::Acquire) {
            return Err(Self::disconnected_error());
        }
        let api = self.api()?;
        let client = self.client.ok_or(AudioBackendError::NotRunning)?;
        let code = unsafe { (api.transport_locate)(client, frame) };
        if code != 0 {
            return Err(AudioBackendError::Failed(
                "locating JACK transport".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(jack)]
impl Drop for JackBackend {
    fn drop(&mut self) {
        if self.running {
            let _ = self.stop();
        }
        let _ = self.shutdown();
    }
}

unsafe fn symbol<T: Copy>(handle: *mut c_void, name: &str) -> Result<T, AudioBackendError> {
    let symbol_name = CString::new(name)
        .map_err(|_| AudioBackendError::Failed(format!("invalid symbol name {name}")))?;
    let Some(pointer) = (unsafe { dynamic_library::symbol(handle, &symbol_name) }) else {
        return Err(AudioBackendError::Failed(format!(
            "audio symbol {name} is unavailable"
        )));
    };
    Ok(unsafe { transmute_copy::<*mut c_void, T>(&pointer) })
}

#[cfg(test)]
#[path = "audio_backend/tests.rs"]
mod tests;
