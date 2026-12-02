use std::path::PathBuf;
use std::sync::{Arc, mpsc};

#[cfg(any(target_os = "ios", target_os = "macos"))]
mod apple;

/// Creates reusable native models on a worker, retaining compiled files between launches.
#[derive(Clone)]
pub struct ModelLoader {
    directory: PathBuf,
}
impl ModelLoader {
    pub(crate) fn new(directory: PathBuf) -> Self {Self {directory}}

    /// `source` names a .mlpackage or .mlmodel. Package filenames are relative to
    /// the package; for a single model, supply a file with the same name as source.
    /// Loading and compilation are synchronous and must run off the UI thread.
    pub fn load(&self, source: &str, files: Vec<(String, Arc<[u8]>)>) -> Result<Model, String> {
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {apple::NativeModel::start(&self.directory, source, files)}
        #[cfg(not(any(target_os = "ios", target_os = "macos")))]
        {let _ = (source, files); Err("Native model inference is unavailable on this platform.".into())}
    }
}

/// A model owned by a dedicated native worker. Clones share that worker, and
/// requests are serialized without moving Objective-C objects between threads.
#[derive(Clone)]
pub struct Model {
    requests: mpsc::Sender<Prediction>,
}
impl Model {
    /// Predict a single tensor. This call waits for the native worker; call from
    /// application background work, never the UI/event-loop thread.
    pub fn predict(&self, input: &str, shape: &[usize], values: &[f32], output: &str) -> Result<Vec<f32>, String> {
        let count = shape.iter().try_fold(1usize, |count, &dimension| {
            if dimension == 0 {None} else {count.checked_mul(dimension)}
        });
        if shape.is_empty() || count != Some(values.len()) || values.iter().any(|v| !v.is_finite()) {
            return Err("The model input is not a finite tensor of the requested shape.".into());
        }
        let (reply, result) = mpsc::sync_channel(1);
        self.requests.send(Prediction {
            input: input.into(), shape: shape.to_vec(), values: values.to_vec(), output: output.into(), reply,
        }).map_err(|_| "The native model worker stopped.".to_string())?;
        result.recv().map_err(|_| "The native model prediction was interrupted.".to_string())?
    }
}

struct Prediction {
    input: String,
    shape: Vec<usize>,
    values: Vec<f32>,
    output: String,
    reply: mpsc::SyncSender<Result<Vec<f32>, String>>,
}
