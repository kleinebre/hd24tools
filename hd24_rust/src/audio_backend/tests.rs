use super::*;
#[cfg(jack)]
use std::sync::MutexGuard;
#[cfg(jack)]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct CountingSource {
    rendered_frames: usize,
}

impl AudioSource for CountingSource {
    fn render(&mut self, frames: usize, output: &mut [f32]) -> usize {
        for sample in output.iter_mut() {
            *sample = 0.25;
        }
        self.rendered_frames += frames;
        frames
    }
}

#[test]
fn null_backend_starts_renders_and_stops() {
    let mut backend = NullAudioBackend::new();
    let source = Arc::new(Mutex::new(CountingSource::default()));

    backend.start(48_000, source.clone()).unwrap();
    assert!(backend.is_running());
    let mut output = vec![0.0; 8];
    backend.render(&mut output).unwrap();
    backend.stop().unwrap();

    assert_eq!(output, vec![0.25; 8]);
    assert_eq!(source.lock().unwrap().rendered_frames, 4);
    assert!(!backend.is_running());
    assert_eq!(backend.sample_rate(), None);
}

#[test]
fn null_backend_rejects_invalid_transitions() {
    let mut backend = NullAudioBackend::new();
    assert_eq!(backend.stop(), Err(AudioBackendError::NotRunning));

    let source = Arc::new(Mutex::new(CountingSource::default()));
    backend.start(48_000, source.clone()).unwrap();
    assert_eq!(
        backend.start(48_000, source),
        Err(AudioBackendError::AlreadyRunning)
    );
}

struct InputCaptureSource {
    captured_input: Arc<Mutex<Vec<f32>>>,
}

impl AudioSource for InputCaptureSource {
    fn render(&mut self, frames: usize, output: &mut [f32]) -> usize {
        output.fill(0.0);
        frames.min(output.len() / 2)
    }

    fn render_with_input(&mut self, frames: usize, input: &[f32], output: &mut [f32]) -> usize {
        let rendered = frames.min(output.len() / 2);
        *self.captured_input.lock().unwrap() = input.to_vec();
        output[..rendered * 2].fill(0.75);
        rendered
    }
}

#[test]
fn audio_source_render_with_input_defaults_to_render() {
    let mut source = CountingSource::default();
    let mut output = vec![0.0; 4];

    let rendered = source.render_with_input(2, &[1.0, 2.0, 3.0, 4.0], &mut output);

    assert_eq!(rendered, 2);
    assert_eq!(output, vec![0.25; 4]);
    assert_eq!(source.rendered_frames, 2);
}

#[test]
fn portaudio_latency_wamples_use_the_round_trip_time() {
    assert_eq!(latency_wamples(0.010, 0.010, 48_000.0), 960);
    assert_eq!(latency_wamples(0.0, 0.0, 48_000.0), 0);
    assert_eq!(latency_wamples(-1.0, 0.005, 44_100.0), 221);
}

#[test]
fn portaudio_latency_wamples_ignore_invalid_times() {
    assert_eq!(latency_wamples(f64::NAN, 0.010, 48_000.0), 0);
    assert_eq!(latency_wamples(0.010, f64::INFINITY, 48_000.0), 0);
    assert_eq!(latency_wamples(0.010, 0.010, 0.0), 0);
    assert_eq!(latency_wamples(0.010, 0.010, f64::NAN), 0);
}

#[test]
fn portaudio_backend_has_a_stable_name() {
    let backend = PortAudioBackend::new();

    assert_eq!(backend.name(), "portaudio");
    assert!(!backend.is_running());
    assert_eq!(backend.sample_rate(), None);
    assert_eq!(PORTAUDIO_INPUT_CHANNELS, 2);
}

#[test]
fn portaudio_callback_passes_stereo_input_to_source() {
    let captured_input = Arc::new(Mutex::new(Vec::new()));
    let source: Arc<Mutex<dyn AudioSource>> = Arc::new(Mutex::new(InputCaptureSource {
        captured_input: captured_input.clone(),
    }));
    let user_data = Box::into_raw(Box::new(source.clone())).cast::<c_void>();
    let input = [0.1_f32, 0.2, 0.3, 0.4];
    let mut output = [0.0_f32; 4];

    let status = unsafe {
        PortAudioBackend::stream_callback(
            input.as_ptr().cast(),
            output.as_mut_ptr().cast(),
            2,
            std::ptr::null(),
            0,
            user_data,
        )
    };

    let _ = unsafe { Box::from_raw(user_data.cast::<Arc<Mutex<dyn AudioSource>>>()) };
    assert_eq!(status, PA_CONTINUE);
    assert_eq!(output, [0.75; 4]);
    assert_eq!(*captured_input.lock().unwrap(), input);
}

#[cfg(unix)]
#[test]
fn dynamic_library_reports_missing_library() {
    assert!(super::dynamic_library::open(c"hd24-rust-missing-library").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn dynamic_library_reads_a_symbol_from_libc() {
    let Some(handle) = super::dynamic_library::open(c"libc.so.6") else {
        panic!("loading libc");
    };
    let found = unsafe { super::dynamic_library::symbol(handle, c"memcpy") };
    let missing = unsafe { super::dynamic_library::symbol(handle, c"hd24-rust-missing-symbol") };
    assert!(found.is_some());
    assert!(missing.is_none());
    unsafe { super::dynamic_library::close(handle) };
}

#[cfg(windows)]
#[test]
fn dynamic_library_reads_a_symbol_from_kernel32() {
    let Some(handle) = super::dynamic_library::open(c"kernel32.dll") else {
        panic!("loading kernel32.dll");
    };
    let found = unsafe { super::dynamic_library::symbol(handle, c"GetCurrentProcessId") };
    let missing = unsafe { super::dynamic_library::symbol(handle, c"hd24-rust-missing-symbol") };
    assert!(found.is_some());
    assert!(missing.is_none());
    unsafe { super::dynamic_library::close(handle) };
}

#[cfg(jack)]
mod jack {
    use super::*;
    const JACK_TRANSPORT_ROLLING: c_int = 1;
    use std::ffi::CStr;
    use std::process::{Child, Command, Stdio};
    use std::ptr;
    use std::thread;
    use std::time::Duration;

    const FAKE_CLIENT: *mut c_void = 0x1000_usize as *mut c_void;
    const FAKE_PORTS_LEN: usize = JACK_OUTPUT_COUNT + JACK_TRACK_PORTS;
    static PORTS: [usize; FAKE_PORTS_LEN] = [0; FAKE_PORTS_LEN];

    #[derive(Debug, Clone, PartialEq)]
    struct RequestSnapshot {
        frames: usize,
        transport_frame: u32,
        playing: bool,
        all_input: bool,
        inputs: Vec<Vec<f32>>,
    }

    #[derive(Default)]
    struct FakeState {
        callback: Option<JackProcessCallback>,
        callback_arg: usize,
        shutdown_callback: Option<unsafe extern "C" fn(*mut c_void)>,
        shutdown_arg: usize,
        activated: bool,
        deactivated: bool,
        clients_created: usize,
        client_new_calls: usize,
        client_open_calls: usize,
        client_open_fails: bool,
        closed: bool,
        playing: bool,
        transport_starts: usize,
        transport_stops: usize,
        located_frame: Option<u32>,
        transport_frame: u32,
        outputs: Vec<Vec<f32>>,
        inputs: Vec<Vec<f32>>,
    }

    struct RecordingSource {
        requests: Arc<Mutex<Vec<RequestSnapshot>>>,
        latencies: Arc<Mutex<Vec<u32>>>,
    }

    impl AudioSource for RecordingSource {
        fn all_input(&self) -> bool {
            true
        }

        fn set_capture_latency_wamples(&mut self, wamples: u32) {
            self.latencies.lock().unwrap().push(wamples);
        }

        fn render(&mut self, _frames: usize, output: &mut [f32]) -> usize {
            output.fill(0.0);
            0
        }

        fn render_jack(
            &mut self,
            request: &JackRenderRequest,
            outputs: &mut [&mut [f32]],
        ) -> usize {
            let snapshot = RequestSnapshot {
                frames: request.frames,
                transport_frame: request.transport_frame,
                playing: request.playing,
                all_input: request.all_input,
                inputs: request
                    .inputs
                    .iter()
                    .map(|buffer| buffer.to_vec())
                    .collect(),
            };
            self.requests.lock().unwrap().push(snapshot);
            for (index, buffer) in outputs.iter_mut().enumerate() {
                buffer.fill(0.01 * (index as f32 + 1.0));
            }
            request.frames
        }
    }

    static STATE: OnceLock<Mutex<FakeState>> = OnceLock::new();
    static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    fn state() -> &'static Mutex<FakeState> {
        STATE.get_or_init(|| Mutex::new(FakeState::default()))
    }

    fn test_lock() -> MutexGuard<'static, ()> {
        let mutex = TEST_LOCK.get_or_init(|| Mutex::new(()));
        match mutex.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn reset_state() {
        let mut guard = state().lock().unwrap();
        *guard = FakeState {
            playing: true,
            transport_frame: 1234,
            outputs: vec![vec![0.0; 4]; JACK_OUTPUT_COUNT],
            inputs: vec![vec![0.25; 4]; JACK_TRACK_PORTS],
            ..FakeState::default()
        };
    }

    unsafe extern "C" fn client_new(_name: *const c_char) -> JackClient {
        let mut guard = state().lock().unwrap();
        guard.clients_created += 1;
        guard.client_new_calls += 1;
        FAKE_CLIENT
    }

    unsafe extern "C" fn client_open(
        _name: *const c_char,
        _options: i32,
        status: *mut i32,
    ) -> JackClient {
        if !status.is_null() {
            unsafe { *status = 0 };
        }
        let mut guard = state().lock().unwrap();
        guard.client_open_calls += 1;
        if guard.client_open_fails {
            return ptr::null_mut();
        }
        guard.clients_created += 1;
        FAKE_CLIENT
    }

    unsafe extern "C" fn client_close(_client: JackClient) -> c_int {
        state().lock().unwrap().closed = true;
        0
    }

    unsafe extern "C" fn set_process_callback(
        _client: JackClient,
        callback: Option<JackProcessCallback>,
        arg: *mut c_void,
    ) -> c_int {
        let mut guard = state().lock().unwrap();
        guard.callback = callback;
        guard.callback_arg = arg as usize;
        0
    }

    unsafe extern "C" fn on_shutdown(
        _client: JackClient,
        callback: unsafe extern "C" fn(*mut c_void),
        arg: *mut c_void,
    ) {
        let mut guard = state().lock().unwrap();
        guard.shutdown_callback = Some(callback);
        guard.shutdown_arg = arg as usize;
    }

    unsafe extern "C" fn sample_rate(_client: JackClient) -> u32 {
        48_000
    }

    unsafe extern "C" fn port_register(
        _client: JackClient,
        name: *const c_char,
        _port_type: *const c_char,
        _flags: c_ulong,
        _buffer_size: c_ulong,
    ) -> JackPort {
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        let index = if let Some(number) = name.strip_prefix("output") {
            number.parse::<usize>().unwrap() - 1
        } else if let Some(number) = name.strip_prefix("input") {
            JACK_OUTPUT_COUNT + number.parse::<usize>().unwrap() - 1
        } else if name == "master_out_L" {
            JACK_TRACK_PORTS
        } else {
            JACK_TRACK_PORTS + 1
        };
        PORTS.get(index).map_or(ptr::null_mut(), |value| {
            std::ptr::from_ref(value) as *mut c_void
        })
    }

    unsafe extern "C" fn port_get_buffer(port: JackPort, _frames: u32) -> *mut c_void {
        let base = PORTS.as_ptr() as usize;
        let index = (port as usize - base) / std::mem::size_of::<usize>();
        let guard = state().lock().unwrap();
        let buffer = if index < JACK_OUTPUT_COUNT {
            guard.outputs.get(index)
        } else {
            guard.inputs.get(index - JACK_OUTPUT_COUNT)
        };
        buffer.map_or(ptr::null_mut(), |values| values.as_ptr() as *mut c_void)
    }

    unsafe extern "C" fn port_latency_range(
        _port: JackPort,
        mode: c_int,
        range: *mut JackLatencyRange,
    ) {
        if range.is_null() {
            return;
        }
        let value = if mode == JACK_CAPTURE_LATENCY { 11 } else { 7 };
        unsafe {
            *range = JackLatencyRange {
                min: value,
                max: value,
            }
        };
    }

    unsafe extern "C" fn activate(_client: JackClient) -> c_int {
        state().lock().unwrap().activated = true;
        0
    }

    unsafe extern "C" fn deactivate(_client: JackClient) -> c_int {
        state().lock().unwrap().deactivated = true;
        0
    }

    unsafe extern "C" fn transport_query(_client: JackClient, _position: *mut c_void) -> c_int {
        i32::from(state().lock().unwrap().playing)
    }

    unsafe extern "C" fn current_frame(_client: JackClient) -> u32 {
        state().lock().unwrap().transport_frame
    }

    unsafe extern "C" fn transport_start(_client: JackClient) {
        let mut guard = state().lock().unwrap();
        guard.transport_starts += 1;
        guard.playing = true;
    }

    unsafe extern "C" fn transport_stop(_client: JackClient) {
        let mut guard = state().lock().unwrap();
        guard.transport_stops += 1;
        guard.playing = false;
    }

    unsafe extern "C" fn transport_locate(_client: JackClient, frame: u32) -> c_int {
        let mut guard = state().lock().unwrap();
        guard.located_frame = Some(frame);
        guard.transport_frame = frame;
        0
    }

    fn api() -> JackApi {
        JackApi {
            client_new,
            client_open: Some(client_open),
            client_close,
            set_process_callback,
            on_shutdown,
            sample_rate,
            port_register,
            port_get_buffer,
            port_latency_range: Some(port_latency_range),
            activate,
            deactivate,
            transport_query,
            current_frame,
            transport_start,
            transport_stop,
            transport_locate,
        }
    }

    #[test]
    fn jack_backend_has_a_stable_name() {
        let backend = JackBackend::new();
        assert_eq!(backend.name(), "jack");
        assert!(!backend.is_running());
    }

    #[test]
    fn jack_backend_reports_unavailable_without_library() {
        let mut backend = JackBackend::with_library_names(&[]);
        let source = Arc::new(Mutex::new(CountingSource::default()));
        assert_eq!(
            backend.start(48_000, source),
            Err(AudioBackendError::Unavailable)
        );
    }

    #[test]
    fn jack_backend_rejects_invalid_transitions() {
        let _guard = test_lock();
        reset_state();
        let mut backend = JackBackend::with_test_api(api());
        assert_eq!(backend.stop(), Err(AudioBackendError::NotRunning));
        let source = Arc::new(Mutex::new(CountingSource::default()));
        backend.start(48_000, source.clone()).unwrap();
        assert_eq!(
            backend.start(48_000, source),
            Err(AudioBackendError::AlreadyRunning)
        );
        backend.stop().unwrap();
    }

    #[test]
    fn jack_callback_writes_ports_and_passes_transport_state() {
        let _guard = test_lock();
        reset_state();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let latencies = Arc::new(Mutex::new(Vec::new()));
        let source = Arc::new(Mutex::new(RecordingSource {
            requests: requests.clone(),
            latencies: latencies.clone(),
        }));
        let mut backend = JackBackend::with_test_api(api());
        backend.start(48_000, source).unwrap();

        let guard = state().lock().unwrap();
        let callback = guard.callback.unwrap();
        let callback_arg = guard.callback_arg as *mut c_void;
        drop(guard);
        assert_eq!(unsafe { callback(4, callback_arg) }, 0);
        assert_eq!(*latencies.lock().unwrap(), vec![18]);

        let snapshots = requests.lock().unwrap();
        assert_eq!(snapshots.len(), 1);
        let guard = state().lock().unwrap();
        assert_eq!(guard.outputs.len(), JACK_OUTPUT_COUNT);
        for (index, buffer) in guard.outputs.iter().enumerate() {
            let expected = vec![0.01 * (index as f32 + 1.0); 4];
            assert_eq!(*buffer, expected);
        }
        assert!(guard.activated);
        assert_eq!(snapshots[0].frames, 4);
        assert_eq!(snapshots[0].transport_frame, 1234);
        assert!(snapshots[0].playing);
        assert!(snapshots[0].all_input);
        assert_eq!(snapshots[0].inputs, vec![vec![0.25; 4]; JACK_TRACK_PORTS]);
        drop(guard);
        backend.stop().unwrap();
        let guard = state().lock().unwrap();
        assert!(guard.deactivated);
        assert!(guard.closed);
    }

    #[test]
    fn jack_backend_set_transport_controls_jack_transport() {
        let _guard = test_lock();
        reset_state();
        let mut backend = JackBackend::with_test_api(api());
        let source = Arc::new(Mutex::new(CountingSource::default()));
        backend.start(48_000, source).unwrap();

        backend.set_transport(false).unwrap();
        {
            let guard = state().lock().unwrap();
            assert_eq!(guard.transport_stops, 1);
            assert!(!guard.playing);
        }
        backend.set_transport(true).unwrap();
        let guard = state().lock().unwrap();
        assert_eq!(guard.transport_starts, 1);
        assert!(guard.playing);
        drop(guard);
        backend.stop().unwrap();
    }

    #[test]
    fn jack_backend_locate_sets_transport_frame() {
        let _guard = test_lock();
        reset_state();
        let mut backend = JackBackend::with_test_api(api());
        let source = Arc::new(Mutex::new(CountingSource::default()));
        backend.start(48_000, source).unwrap();

        backend.locate(9_876).unwrap();
        let guard = state().lock().unwrap();
        assert_eq!(guard.located_frame, Some(9_876));
        assert_eq!(guard.transport_frame, 9_876);
        drop(guard);
        backend.stop().unwrap();
    }

    fn trigger_shutdown() {
        let (callback, arg) = {
            let guard = state().lock().unwrap();
            (guard.shutdown_callback, guard.shutdown_arg as *mut c_void)
        };
        let callback = callback.expect("JACK shutdown callback");
        unsafe { callback(arg) };
    }

    #[test]
    fn jack_backend_handles_jack_shutdown_without_touching_dead_client() {
        let _guard = test_lock();
        reset_state();
        let mut backend = JackBackend::with_test_api(api());
        let source: Arc<Mutex<dyn AudioSource>> = Arc::new(Mutex::new(CountingSource::default()));
        backend.start(48_000, source).unwrap();

        trigger_shutdown();

        assert!(!backend.is_running());
        assert_eq!(
            backend.set_transport(true),
            Err(AudioBackendError::Failed(
                "JACK server disconnected".to_owned()
            ))
        );
        assert_eq!(backend.stop(), Ok(()));
        let guard = state().lock().unwrap();
        assert!(!guard.deactivated);
        assert!(!guard.closed);
    }

    #[test]
    fn jack_process_callback_ignores_cycles_after_shutdown() {
        let _guard = test_lock();
        reset_state();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let source: Arc<Mutex<dyn AudioSource>> = Arc::new(Mutex::new(RecordingSource {
            requests: requests.clone(),
            latencies: Arc::new(Mutex::new(Vec::new())),
        }));
        let mut backend = JackBackend::with_test_api(api());
        backend.start(48_000, source).unwrap();
        trigger_shutdown();
        let (callback, arg) = {
            let guard = state().lock().unwrap();
            (
                guard.callback.expect("JACK process callback"),
                guard.callback_arg as *mut c_void,
            )
        };

        unsafe { callback(4, arg) };

        assert!(requests.lock().unwrap().is_empty());
        backend.stop().unwrap();
    }

    #[test]
    fn jack_backend_is_available_checks_the_jack_server() {
        let _guard = test_lock();
        reset_state();
        let mut backend = JackBackend::with_test_api(api());
        assert!(backend.is_available());
        let guard = state().lock().unwrap();
        assert_eq!(guard.clients_created, 1);
        assert_eq!(guard.client_open_calls, 1);
        assert_eq!(guard.client_new_calls, 0);
        assert!(guard.closed);
    }

    #[test]
    fn jack_backend_does_not_use_deprecated_client_new_when_open_fails() {
        let _guard = test_lock();
        reset_state();
        state().lock().unwrap().client_open_fails = true;
        let mut backend = JackBackend::with_test_api(api());

        assert!(!backend.is_available());
        let guard = state().lock().unwrap();
        assert_eq!(guard.client_open_calls, 1);
        assert_eq!(guard.client_new_calls, 0);
        assert!(!guard.closed);
    }

    struct DummyJackServer {
        child: Child,
    }

    impl DummyJackServer {
        fn start() -> Self {
            let child = Command::new("jackd")
                .args(["-d", "dummy", "-r", "48000", "-p", "512"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("starting jackd");
            let server = Self { child };
            for _ in 0..100 {
                let Some(library) = dynamic_library::open(c"libjack.so.0") else {
                    thread::sleep(Duration::from_millis(20));
                    continue;
                };
                let result = unsafe {
                    let open: unsafe extern "C" fn(*const c_char, i32, *mut i32) -> JackClient =
                        symbol(library, "jack_client_open").unwrap();
                    let close: unsafe extern "C" fn(JackClient) -> c_int =
                        symbol(library, "jack_client_close").unwrap();
                    let client = open(
                        c"hd24-test-probe".as_ptr(),
                        JACK_NO_START_SERVER,
                        ptr::null_mut(),
                    );
                    if client.is_null() {
                        false
                    } else {
                        close(client);
                        true
                    }
                };
                unsafe { dynamic_library::close(library) };
                if result {
                    return server;
                }
                thread::sleep(Duration::from_millis(20));
            }
            panic!("jackd did not start");
        }

        fn query_client(&self) -> (*mut c_void, JackClient) {
            let Some(library) = dynamic_library::open(c"libjack.so.0") else {
                panic!("loading libjack");
            };
            let open: unsafe extern "C" fn(*const c_char, i32, *mut i32) -> JackClient =
                unsafe { symbol(library, "jack_client_open").unwrap() };
            let client = unsafe {
                open(
                    c"hd24-test-query".as_ptr(),
                    JACK_NO_START_SERVER,
                    ptr::null_mut(),
                )
            };
            assert!(!client.is_null(), "cannot connect to test JACK server");
            (library, client)
        }
    }

    impl Drop for DummyJackServer {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn transport_state(server: &DummyJackServer) -> c_int {
        let (library, client) = server.query_client();
        let query: unsafe extern "C" fn(JackClient, *mut c_void) -> c_int =
            unsafe { symbol(library, "jack_transport_query").unwrap() };
        let state = unsafe { query(client, ptr::null_mut()) };
        unsafe {
            let close: unsafe extern "C" fn(JackClient) -> c_int =
                symbol(library, "jack_client_close").unwrap();
            close(client);
            dynamic_library::close(library);
        }
        state
    }

    fn wait_for_transport_state(server: &DummyJackServer, expected: c_int) -> c_int {
        for _ in 0..500 {
            let state = transport_state(server);
            if state == expected {
                return state;
            }
            thread::sleep(Duration::from_millis(20));
        }
        transport_state(server)
    }

    fn registered_port_names(server: &DummyJackServer) -> Vec<String> {
        let (library, client) = server.query_client();
        let get_ports: unsafe extern "C" fn(
            JackClient,
            *const c_char,
            *const c_char,
            c_ulong,
        ) -> *mut *mut c_char = unsafe { symbol(library, "jack_get_ports").unwrap() };
        let free: unsafe extern "C" fn(*mut c_void) =
            unsafe { symbol(library, "jack_free").unwrap() };
        let names = unsafe { get_ports(client, ptr::null(), ptr::null(), 0) };
        let mut result = Vec::new();
        if !names.is_null() {
            for index in 0.. {
                let pointer = unsafe { *names.add(index) };
                if pointer.is_null() {
                    break;
                }
                result.push(
                    unsafe { CStr::from_ptr(pointer.cast()) }
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            unsafe { free(names.cast()) };
        }
        unsafe {
            let close: unsafe extern "C" fn(JackClient) -> c_int =
                symbol(library, "jack_client_close").unwrap();
            close(client);
            dynamic_library::close(library);
        }
        result
    }

    #[test]
    fn jack_backend_registers_output_ports_with_running_server() {
        let _guard = test_lock();
        let server = DummyJackServer::start();
        let source = Arc::new(Mutex::new(CountingSource::default()));
        let mut backend = JackBackend::new();
        backend.start(0, source).unwrap();
        let names = registered_port_names(&server);
        assert!(
            names.contains(&"HD24connect:output1".to_owned()),
            "missing output1 in {names:?}"
        );
        assert!(
            names.contains(&"HD24connect:master_out_L".to_owned()),
            "missing master_out_L in {names:?}"
        );
        backend.stop().unwrap();
    }

    #[test]
    fn jack_backend_controls_transport_with_current_jack_api() {
        let _guard = test_lock();
        let server = DummyJackServer::start();
        let source = Arc::new(Mutex::new(CountingSource::default()));
        let mut backend = JackBackend::new();
        backend.start(0, source).unwrap();

        assert_eq!(backend.set_transport(true), Ok(()));
        assert_eq!(
            wait_for_transport_state(&server, JACK_TRANSPORT_ROLLING),
            JACK_TRANSPORT_ROLLING
        );
        assert_eq!(backend.set_transport(false), Ok(()));
        assert_eq!(
            wait_for_transport_state(&server, JACK_TRANSPORT_STOPPED),
            JACK_TRANSPORT_STOPPED
        );

        backend.stop().unwrap();
    }

    #[test]
    fn jack_backend_stop_is_idempotent_with_current_jack_api() {
        let _guard = test_lock();
        let _server = DummyJackServer::start();
        let source = Arc::new(Mutex::new(CountingSource::default()));
        let mut backend = JackBackend::new();
        backend.start(0, source).unwrap();

        assert_eq!(backend.set_transport(false), Ok(()));
        assert_eq!(backend.set_transport(false), Ok(()));

        backend.stop().unwrap();
    }
}
