//! UI-independent scheduler state, typed events and background execution.
use super::AppState;
use serde::Serialize;
use serde_json::Value;
use std::any::Any;
use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub name: String,
    pub payload: Value,
}

#[derive(Clone)]
pub struct AppHandle {
    pub(super) inner: Arc<AppState>,
    pub(super) events: Arc<Mutex<VecDeque<Event>>>,
    pub(super) window: Arc<AtomicIsize>,
}

pub struct State<'a, T>(pub &'a T);
impl<T> Deref for State<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0
    }
}

impl AppHandle {
    pub fn state<T: 'static>(&self) -> State<'_, T> {
        State(
            (&*self.inner as &dyn Any)
                .downcast_ref()
                .expect("scheduler state type"),
        )
    }

    pub fn emit(&self, name: &str, payload: impl Serialize) -> Result<(), String> {
        let payload = serde_json::to_value(payload).map_err(|e| e.to_string())?;
        let mut events = self.events.lock().map_err(|e| e.to_string())?;
        events.push_back(Event {
            name: name.into(),
            payload,
        });
        while events.len() > 200 {
            events.pop_front();
        }
        Ok(())
    }

    pub fn main_window(&self) -> Option<NativeWindow> {
        let hwnd = self.window.load(Ordering::Relaxed);
        (hwnd != 0).then_some(NativeWindow(hwnd))
    }
}

#[derive(Clone, Copy)]
pub struct NativeWindow(isize);
impl NativeWindow {
    pub fn hide(&self) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            let hwnd = self.0 as winapi::shared::windef::HWND;
            if winapi::um::winuser::IsWindow(hwnd) == 0 {
                return Err("窗口已关闭".into());
            }
            winapi::um::winuser::ShowWindow(hwnd, winapi::um::winuser::SW_HIDE);
        }
        Ok(())
    }
    pub fn show(&self) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            winapi::um::winuser::ShowWindow(self.0 as _, winapi::um::winuser::SW_RESTORE);
        }
        Ok(())
    }
    pub fn set_focus(&self) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            winapi::um::winuser::SetForegroundWindow(self.0 as _);
        }
        Ok(())
    }
}

pub mod async_runtime {
    use super::*;
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("scheduler runtime")
            })
            .spawn(future)
    }
}
