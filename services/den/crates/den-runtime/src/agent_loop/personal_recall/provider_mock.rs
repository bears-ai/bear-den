//! Local catalog and inference endpoint; no test contacts a real gateway/provider.
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::Duration,
};

pub(super) struct ProviderMock {
    pub url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
    reply_text: Arc<Mutex<String>>,
    retry_once: Arc<AtomicBool>,
    retry_release: Arc<(Mutex<bool>, Condvar)>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl ProviderMock {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let reply_text = Arc::new(Mutex::new("ok".to_owned()));
        let retry_once = Arc::new(AtomicBool::new(false));
        let retry_release = Arc::new((Mutex::new(false), Condvar::new()));
        let captured = bodies.clone();
        let stopped = stop.clone();
        let response_text = reply_text.clone();
        let should_retry = retry_once.clone();
        let release_retry = retry_release.clone();
        let worker = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        stream
                            .set_write_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let Some((headers, body)) = read_request(&mut stream) else {
                            continue;
                        };
                        let (content_type, response) = if headers.starts_with("GET ") {
                            ("application/json", json!({"data": [{
                                "id": "openai/gpt-4.1", "owned_by": "openai", "context_length": 1047576,
                                "supported_methods": ["chat_completions"], "supported_parameters": ["tools"],
                            }], "next_page_token": null}).to_string())
                        } else {
                            captured
                                .lock()
                                .unwrap()
                                .push(serde_json::from_slice(&body).unwrap());
                            if should_retry.swap(false, Ordering::AcqRel) {
                                let (released, signal) = &*release_retry;
                                let (released, _) = signal
                                    .wait_timeout_while(
                                        released.lock().unwrap(),
                                        Duration::from_secs(10),
                                        |released| !*released,
                                    )
                                    .unwrap();
                                assert!(*released, "test did not release the retry response");
                                let response = json!({"error": {"message": "retry local test request", "type": "rate_limit_error"}}).to_string();
                                let _ = write!(stream, "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len());
                                continue;
                            }
                            let delta = json!({"choices": [{"delta": {"content": response_text.lock().unwrap().clone()}, "finish_reason": null}]});
                            ("text/event-stream", format!(
                                "data: {delta}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
                            ))
                        };
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("local provider accept failed: {error}"),
                }
            }
        });
        Self {
            url: format!("http://{address}/v1"),
            bodies,
            reply_text,
            retry_once,
            retry_release,
            stop,
            worker: Some(worker),
        }
    }

    pub fn bodies(&self) -> Vec<Value> {
        self.bodies.lock().unwrap().clone()
    }

    pub fn reply_text(&self, text: &str) {
        *self.reply_text.lock().unwrap() = text.to_owned();
    }

    pub fn hold_first_retry(&self) {
        *self.retry_release.0.lock().unwrap() = false;
        self.retry_once.store(true, Ordering::Release);
    }

    pub fn release_retry(&self) {
        *self.retry_release.0.lock().unwrap() = true;
        self.retry_release.1.notify_all();
    }
}

impl Drop for ProviderMock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.release_retry();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = stream.read(&mut buffer).ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&buffer[..count]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            let headers = String::from_utf8(bytes[..end].to_vec()).ok()?;
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            while bytes.len() < end + 4 + length {
                let count = stream.read(&mut buffer).ok()?;
                if count == 0 {
                    return None;
                }
                bytes.extend_from_slice(&buffer[..count]);
            }
            return Some((headers, bytes[end + 4..end + 4 + length].to_vec()));
        }
    }
}
