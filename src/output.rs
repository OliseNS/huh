use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::api::{ChatResponse, StreamUpdate, parse_stream_line};
use crate::render::{DIM, GREEN, RESET, Renderer, color_allowed};

const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPINNER_INTERVAL: Duration = Duration::from_millis(80);

pub(crate) struct Spinner {
    signal: Option<Arc<(Mutex<bool>, Condvar)>>,
    handle: Option<JoinHandle<()>>,
}

impl Spinner {
    pub(crate) fn start() -> Self {
        if !io::stderr().is_terminal() {
            return Self::inactive();
        }

        let signal = Arc::new((Mutex::new(false), Condvar::new()));
        let thread_signal = Arc::clone(&signal);
        let color = color_allowed();
        let handle = thread::spawn(move || {
            let (lock, condvar) = &*thread_signal;
            let mut frame = 0usize;
            let mut stopped = lock.lock().unwrap_or_else(|poison| poison.into_inner());
            while !*stopped {
                let glyph = SPINNER_FRAMES[frame % SPINNER_FRAMES.len()];
                {
                    let mut stderr = io::stderr().lock();
                    let _ = if color {
                        write!(stderr, "\r{DIM}{glyph}{RESET} thinking…")
                    } else {
                        write!(stderr, "\r{glyph} thinking…")
                    };
                    let _ = stderr.flush();
                }
                frame += 1;
                let (guard, _) = condvar
                    .wait_timeout(stopped, SPINNER_INTERVAL)
                    .unwrap_or_else(|poison| poison.into_inner());
                stopped = guard;
            }
        });

        Self {
            signal: Some(signal),
            handle: Some(handle),
        }
    }

    fn inactive() -> Self {
        Self {
            signal: None,
            handle: None,
        }
    }

    fn stop(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        if let Some(signal) = self.signal.take() {
            let (lock, condvar) = &*signal;
            let mut stopped = lock.lock().unwrap_or_else(|poison| poison.into_inner());
            *stopped = true;
            condvar.notify_one();
        }
        let _ = handle.join();
        let mut stderr = io::stderr().lock();
        let _ = write!(stderr, "\r\x1b[K");
        let _ = stderr.flush();
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop();
    }
}

struct SpinnerGuardWriter<'a, W> {
    spinner: &'a mut Spinner,
    out: &'a mut W,
}

impl<W: Write> Write for SpinnerGuardWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !buf.is_empty() {
            self.spinner.stop();
        }
        self.out.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

pub(crate) fn stream_answer(
    response: ChatResponse,
    spinner: Spinner,
    request_start: Instant,
) -> Result<String, String> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    stream_response(
        response,
        spinner,
        request_start,
        Renderer::stdout(),
        &mut out,
    )
}

pub(crate) fn print_answer(answer: &str) -> Result<(), String> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut renderer = Renderer::stdout();
    renderer
        .write(answer, &mut out)
        .and_then(|()| renderer.finish(&mut out))
        .map_err(|error| format!("failed to write output: {error}"))
}

fn stream_response(
    response: ChatResponse,
    spinner: Spinner,
    request_start: Instant,
    renderer: Renderer,
    out: &mut impl Write,
) -> Result<String, String> {
    let mut state = StreamState::new(renderer, spinner);
    let mut reader = BufReader::new(response.into_body().into_reader());
    let mut line = Vec::new();
    let mut failure = None;

    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {
                let decoded = String::from_utf8_lossy(&line);
                if let Err(error) = state.handle_line(&decoded, out) {
                    failure = Some(error);
                    break;
                }
            }
            Err(error) => {
                failure = Some(format!("stream failed: {error}"));
                break;
            }
        }
    }

    let elapsed = request_start.elapsed();
    let finish = state.finish(out);
    if let Some(error) = failure {
        return Err(error);
    }
    finish?;

    if !state.done && !state.answer.is_empty() {
        eprintln!("warning: stream ended without [DONE]; answer may be incomplete");
    }
    state.report_tps(elapsed);
    Ok(state.answer)
}

struct StreamState {
    renderer: Renderer,
    spinner: Spinner,
    fallback_chars: u64,
    usage_tokens: Option<u64>,
    answer: String,
    done: bool,
}

impl StreamState {
    fn new(renderer: Renderer, spinner: Spinner) -> Self {
        Self {
            renderer,
            spinner,
            fallback_chars: 0,
            usage_tokens: None,
            answer: String::new(),
            done: false,
        }
    }

    fn handle_line(&mut self, line: &str, out: &mut impl Write) -> Result<(), String> {
        match parse_stream_line(line)? {
            StreamUpdate::Ignore => Ok(()),
            StreamUpdate::Done => {
                self.done = true;
                Ok(())
            }
            StreamUpdate::Error(message) => {
                if self.answer.is_empty() {
                    Err(format!("stream error: {message}"))
                } else {
                    // Providers can send a trailing error after the answer
                    // content (for example when a forced server-tool loop
                    // fails on a second call). The answer already streamed
                    // is usable, so keep it like an EOF-truncated stream.
                    eprintln!("warning: stream error after answer content: {message}");
                    Ok(())
                }
            }
            StreamUpdate::Delta {
                content,
                reasoning,
                tokens,
            } => {
                if let Some(tokens) = tokens {
                    self.usage_tokens = Some(tokens);
                }

                if let Some(reasoning) = reasoning {
                    self.fallback_chars += reasoning.chars().count() as u64;
                }

                if let Some(text) = content {
                    self.fallback_chars += text.chars().count() as u64;
                    self.answer.push_str(&text);
                    let mut guarded = SpinnerGuardWriter {
                        spinner: &mut self.spinner,
                        out,
                    };
                    self.renderer
                        .write(&text, &mut guarded)
                        .map_err(|error| format!("failed to write output: {error}"))?;
                }
                Ok(())
            }
        }
    }

    fn finish(&mut self, out: &mut impl Write) -> Result<(), String> {
        self.spinner.stop();
        self.renderer
            .finish(out)
            .map_err(|error| format!("failed to write output: {error}"))
    }

    fn report_tps(&self, elapsed: Duration) {
        if !io::stderr().is_terminal() {
            return;
        }

        let (tokens, estimated) = match self.usage_tokens {
            Some(tokens) => (tokens as f64, false),
            None if self.fallback_chars > 0 => ((self.fallback_chars as f64 / 4.0).ceil(), true),
            None => return,
        };

        let Some(message) = tps_message(tokens, elapsed, estimated) else {
            return;
        };

        if color_allowed() {
            eprintln!("{GREEN}{message}{RESET}");
        } else {
            eprintln!("{message}");
        }
    }
}

fn tps_message(tokens: f64, elapsed: Duration, estimated: bool) -> Option<String> {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return None;
    }

    let tps = tokens / seconds;
    Some(if estimated {
        format!("tps: {tps:.1} (estimated)")
    } else {
        format!("tps: {tps:.1}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stream_events() {
        let mut state = StreamState::new(Renderer::plain(), Spinner::inactive());
        let mut out = Vec::new();
        state
            .handle_line(
                r#"data: {"choices":[{"delta":{"content":"hel"}}]}"#,
                &mut out,
            )
            .unwrap();
        state
            .handle_line(
                r#"data: {"choices":[{"delta":{"content":"lo\n"}}]}"#,
                &mut out,
            )
            .unwrap();
        state.handle_line("", &mut out).unwrap();
        state.handle_line("data: [DONE]", &mut out).unwrap();
        state.finish(&mut out).unwrap();
        assert!(state.done);
        assert_eq!(String::from_utf8(out).unwrap(), "hello\n");
        assert_eq!(state.answer, "hello\n");
    }

    #[test]
    fn surfaces_stream_errors() {
        let mut state = StreamState::new(Renderer::plain(), Spinner::inactive());
        let mut out = Vec::new();
        let error = state
            .handle_line(r#"data: {"error":{"message":"nope"}}"#, &mut out)
            .unwrap_err();
        assert_eq!(error, "stream error: nope");
    }

    #[test]
    fn keeps_answer_when_stream_errors_after_content() {
        let payload = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n",
            "data: {\"choices\":[],\"error\":{\"message\":\"late failure\"}}\n",
            "data: [DONE]"
        );
        let mut out = Vec::new();
        let answer = stream_response(
            response(payload),
            Spinner::inactive(),
            Instant::now(),
            Renderer::plain(),
            &mut out,
        )
        .unwrap();
        assert_eq!(answer, "hello");
    }

    #[test]
    fn reports_end_to_end_throughput() {
        assert_eq!(
            tps_message(100.0, Duration::from_secs(2), false).as_deref(),
            Some("tps: 50.0")
        );
        assert_eq!(
            tps_message(100.0, Duration::from_secs(2), true).as_deref(),
            Some("tps: 50.0 (estimated)")
        );
        assert_eq!(tps_message(100.0, Duration::ZERO, false), None);
    }

    fn response(data: &str) -> ChatResponse {
        let body = ureq::Body::builder().data(data.as_bytes().to_vec());
        ureq::http::Response::builder()
            .status(200)
            .body(body)
            .unwrap()
    }

    #[test]
    fn streams_complete_and_trailing_lines() {
        let payload = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello \"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n",
            "data: [DONE]"
        );
        let mut out = Vec::new();
        let answer = stream_response(
            response(payload),
            Spinner::inactive(),
            Instant::now(),
            Renderer::plain(),
            &mut out,
        )
        .unwrap();
        assert_eq!(answer, "hello world");
        assert_eq!(String::from_utf8(out).unwrap(), "hello world\n");
    }

    #[test]
    fn spinner_stops_immediately_without_waiting_full_interval() {
        let signal = Arc::new((Mutex::new(false), Condvar::new()));
        let thread_signal = Arc::clone(&signal);
        let handle = thread::spawn(move || {
            let (lock, condvar) = &*thread_signal;
            let mut stopped = lock.lock().unwrap();
            while !*stopped {
                let (guard, _) = condvar
                    .wait_timeout(stopped, Duration::from_secs(5))
                    .unwrap();
                stopped = guard;
            }
        });
        let mut spinner = Spinner {
            signal: Some(signal),
            handle: Some(handle),
        };
        let started = Instant::now();
        let mut out = Vec::new();
        {
            let mut guarded = SpinnerGuardWriter {
                spinner: &mut spinner,
                out: &mut out,
            };
            guarded.write_all(b"").unwrap();
            assert!(guarded.spinner.handle.is_some());
            guarded.write_all(b"hi").unwrap();
            assert!(guarded.spinner.handle.is_none());
        }
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(out, b"hi");
    }
}
