//! Gives work to the web workers and collects what they return.

use anyhow::{anyhow, Result};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{MessageEvent, Worker};

/// Jobs that a worker has at the same time, so that it can unpack one while it waits for the other.
const JOBS_PER_WORKER: usize = 3;

#[wasm_bindgen]
extern "C" {
    /// These are in `web/index.html`, which knows the names of the folders.
    ///
    /// It starts downloading the first files before anything else.
    #[wasm_bindgen(js_name = loadStarFile)]
    fn load_star_file(name: &str) -> js_sys::Promise;
    #[wasm_bindgen(catch, js_name = makeStarWorker)]
    fn make_star_worker() -> Result<Worker, JsValue>;
}

/// A part of a file on the server.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    pub url: String,
    /// Under which name the browser keeps it.
    pub key: String,
    pub offset: u64,
    pub bytes: u32,
}

#[derive(Serialize)]
struct Message<'a> {
    id: u32,
    kind: &'a str,
    job: &'a str,
    files: [Option<&'a [Part]>; 2],
    offline: bool,
}

/// What came back from a worker.
pub struct Done {
    pub id: u32,
    /// Bytes from the server rather than from the browser's cache.
    pub downloaded: u64,
    pub result: Result<Output, Failure>,
}

pub struct Output {
    /// JSON.
    pub header: String,
    pub stars: Vec<u8>,
}

pub enum Failure {
    Canceled,
    /// Downloads are paused, and the browser has not kept it.
    Paused,
    Error(String),
}

type Inbox = Rc<RefCell<VecDeque<JsValue>>>;
type Files = Rc<RefCell<Vec<(&'static str, Result<js_sys::ArrayBuffer, String>)>>>;

pub struct Loader {
    workers: Vec<Worker>,
    /// Which worker has the job.
    running: HashMap<u32, usize>,
    next_id: u32,
    inbox: Inbox,
    files: Files,
    ctx: egui::Context,
}

fn get(object: &JsValue, name: &str) -> JsValue {
    js_sys::Reflect::get(object, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

fn set(object: &JsValue, name: &str, value: &JsValue) {
    // Only fails for objects that do not allow it.
    let _ = js_sys::Reflect::set(object, &name.into(), value);
}

pub fn error_text(e: &JsValue) -> String {
    let message = get(e, "message").as_string();
    message.or_else(|| e.as_string()).unwrap_or_else(|| format!("{e:?}"))
}

impl Loader {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            workers: Vec::new(),
            running: HashMap::new(),
            next_id: 0,
            inbox: Inbox::default(),
            files: Files::default(),
            ctx,
        }
    }

    /// Start the workers, for this version of the packed files. They keep parts of them in the browser's cache.
    pub fn start_workers(&mut self, version: &str) -> Result<()> {
        let cores = web_sys::window().map_or(4.0, |w| w.navigator().hardware_concurrency());
        // The page itself, the browser and the graphics driver need some too.
        let workers = (cores as usize / 2).clamp(2, 6);
        for i in 0..workers {
            let worker = make_star_worker()
                .map_err(|e| anyhow!("a web worker could not start: {}", error_text(&e)))?;
            let (inbox, ctx) = (self.inbox.clone(), self.ctx.clone());
            let receive = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
                inbox.borrow_mut().push_back(e.data());
                ctx.request_repaint();
            });
            worker.set_onmessage(Some(receive.as_ref().unchecked_ref()));
            // The workers live as long as the page.
            receive.forget();
            let hello = js_sys::Object::new();
            // Compiled only once.
            set(&hello, "module", &wasm_bindgen::module());
            set(&hello, "version", &version.into());
            set(&hello, "tidy", &(i == 0).into());
            worker.post_message(&hello).map_err(|e| anyhow!("{}", error_text(&e)))?;
            self.workers.push(worker);
        }
        Ok(())
    }

    /// Whether the workers have enough to do. `extra` is for jobs that should not wait for others.
    pub fn is_busy(&self, extra: bool) -> bool {
        self.running.len() >= self.workers.len() * (JOBS_PER_WORKER + extra as usize)
    }

    fn post(&mut self, message: &JsValue, transfer: Option<&js_sys::ArrayBuffer>) -> Result<u32> {
        let id = self.next_id;
        self.next_id += 1;
        let jobs_of = |w: usize| self.running.values().filter(|&&v| v == w).count();
        let worker = (0..self.workers.len()).min_by_key(|&w| jobs_of(w));
        let worker = worker.ok_or_else(|| anyhow!("the web workers are not running"))?;
        set(message, "id", &id.into());
        let list: js_sys::Array = transfer.into_iter().collect();
        self.workers[worker]
            .post_message_with_transfer(message, &list)
            .map_err(|e| anyhow!("{}", error_text(&e)))?;
        self.running.insert(id, worker);
        Ok(id)
    }

    /// Hand over a job with the parts it needs of `render.bin` and `detail.bin`. Returns its number.
    pub fn start(
        &mut self,
        kind: &str,
        job: &impl Serialize,
        files: [Option<&[Part]>; 2],
        offline: bool,
    ) -> Result<u32> {
        let job = serde_json::to_string(job)?;
        let message = serde_json::to_string(&Message { id: 0, kind, job: &job, files, offline })?;
        let message = js_sys::JSON::parse(&message).map_err(|e| anyhow!("{}", error_text(&e)))?;
        self.post(&message, None)
    }

    /// Let a worker unpack a file with bright stars.
    pub fn start_shell(&mut self, shell: u8, file: &js_sys::ArrayBuffer) -> Result<u32> {
        let message = js_sys::Object::new();
        set(&message, "kind", &"shell".into());
        set(&message, "job", &shell.to_string().into());
        set(&message, "file", file);
        self.post(&message, Some(file))
    }

    /// The job will still be returned, as [`Failure::Canceled`] or finished.
    pub fn cancel(&self, id: u32) {
        if let Some(&worker) = self.running.get(&id) {
            let message = js_sys::Object::new();
            set(&message, "cancel", &id.into());
            let _ = self.workers[worker].post_message(&message);
        }
    }

    /// The next finished job.
    pub fn next_done(&mut self) -> Option<Done> {
        let message = self.inbox.borrow_mut().pop_front()?;
        let id = get(&message, "id").as_f64().unwrap_or(0.0) as u32;
        self.running.remove(&id);
        let result = match get(&message, "error").as_string() {
            None => {
                let stars = get(&message, "stars").dyn_into::<js_sys::Uint8Array>();
                let stars = stars.map_or(Vec::new(), |s| s.to_vec());
                Ok(Output { header: get(&message, "header").as_string().unwrap_or_default(), stars })
            }
            Some(e) if e.is_empty() => Err(Failure::Canceled),
            Some(_) if get(&message, "missing").is_truthy() => Err(Failure::Paused),
            Some(e) => Err(Failure::Error(e)),
        };
        let downloaded = get(&message, "downloaded").as_f64().unwrap_or(0.0) as u64;
        Some(Done { id, downloaded, result })
    }

    /// Download one of the [`super::start_files`]. [`Self::next_file`] will return it.
    pub fn fetch(&self, name: &'static str) {
        let (files, ctx) = (self.files.clone(), self.ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let file = JsFuture::from(load_star_file(name)).await;
            let file = file.map(|f| f.unchecked_into()).map_err(|e| error_text(&e));
            files.borrow_mut().push((name, file));
            ctx.request_repaint();
        });
    }

    pub fn next_file(&self) -> Option<(&'static str, Result<js_sys::ArrayBuffer, String>)> {
        self.files.borrow_mut().pop()
    }
}
