//! Reads the terminal on its own thread, and steps aside while another program has the terminal.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use crossterm::event;

use super::app::AppEvent;

/// How often the thread looks whether it was asked to step aside.
// lint-allow(hardcoded-limit): an internal poll step that nobody would tune
const WAIT: Duration = Duration::from_millis(50);

pub struct InputReader {
    reading: Arc<Mutex<()>>,
    paused: Arc<AtomicBool>,
}

impl InputReader {
    pub fn spawn(events: mpsc::Sender<AppEvent>) -> Self {
        let reading = Arc::new(Mutex::new(()));
        let paused = Arc::new(AtomicBool::new(false));
        let (gate, pause) = (reading.clone(), paused.clone());
        std::thread::spawn(move || {
            // lint-allow(unbounded-loop): reads until the terminal fails or the dashboard ends
            loop {
                if pause.load(Ordering::SeqCst) {
                    std::thread::sleep(WAIT);
                    continue;
                }
                let _reading = gate.lock().unwrap_or_else(PoisonError::into_inner);
                let ready = match event::poll(WAIT) {
                    Ok(ready) => ready,
                    Err(_) => break,
                };
                if !ready {
                    continue;
                }
                let Ok(ev) = event::read() else { break };
                if events.send(AppEvent::Terminal(ev, Instant::now())).is_err() {
                    break;
                }
            }
        });
        Self { reading, paused }
    }

    /// Runs `work` while the thread reads nothing, so that what is typed reaches `work`.
    pub fn paused<T>(&self, work: impl FnOnce() -> T) -> T {
        self.paused.store(true, Ordering::SeqCst);
        let guard = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        let result = work();
        drop(guard);
        self.paused.store(false, Ordering::SeqCst);
        result
    }
}
