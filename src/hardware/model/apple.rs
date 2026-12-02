use objc2::{AnyThread, rc::{Retained, autoreleasepool}, runtime::{AnyObject, ProtocolObject}};
use objc2_core_ml::{
    MLComputeUnits, MLDictionaryFeatureProvider, MLFeatureProvider, MLModel,
    MLModelConfiguration, MLMultiArray, MLMultiArrayDataType,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSFileManager, NSNumber, NSProcessInfo, NSString, NSURL,
    NSURLIsExcludedFromBackupKey,
};
use sha2::{Digest, Sha256};

use std::path::{Component, Path};
use std::sync::{Arc, mpsc};

use super::{Model, Prediction};

pub(super) struct NativeModel(Retained<MLModel>);
impl NativeModel {
    pub(super) fn start(directory: &Path, source: &str, files: Vec<(String, Arc<[u8]>)>) -> Result<Model, String> {
        let (requests, receiver) = mpsc::channel();
        let (ready, loaded) = mpsc::sync_channel(1);
        let directory = directory.to_owned();
        let source = source.to_owned();
        std::thread::Builder::new().name("native-model".into()).spawn(move || {
            let model = autoreleasepool(|_| Self::load(&directory, &source, files));
            let model = match model {
                Ok(model) => {if ready.send(Ok(())).is_err() {return;} model},
                Err(error) => {let _ = ready.send(Err(error)); return;},
            };
            while let Ok(request) = receiver.recv() {
                let result = autoreleasepool(|_| model.predict(&request));
                let _ = request.reply.send(result);
            }
        }).map_err(|error| format!("Could not start native model worker: {error}"))?;
        loaded.recv().map_err(|_| "Native model loading was interrupted.".to_string())??;
        Ok(Model {requests})
    }

    fn relative(path: &str) -> bool {
        !path.is_empty() && Path::new(path).components().all(|part| matches!(part, Component::Normal(_)))
    }

    fn load(directory: &Path, source: &str, mut files: Vec<(String, Arc<[u8]>)>) -> Result<Self, String> {
        if !Self::relative(source) || files.is_empty() || files.iter().any(|(path, _)| !Self::relative(path)) {
            return Err("Model files must use relative paths inside their package.".into());
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        if files.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err("The model package contains duplicate file paths.".into());
        }
        let mut digest = Sha256::new();
        digest.update(b"maverick-coreml-v1");
        digest.update(NSProcessInfo::processInfo().operatingSystemVersionString().to_string());
        digest.update((source.len() as u64).to_le_bytes());
        digest.update(source.as_bytes());
        for (name, bytes) in &files {
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name.as_bytes());
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        // Compiled models are reproducible cache data, not user documents.
        unsafe {
            let excluded = NSNumber::new_bool(true);
            let _ = Self::url(directory)?.setResourceValue_forKey_error(Some(&excluded), NSURLIsExcludedFromBackupKey);
        }
        let compiled = directory.join(format!("{:x}.mlmodelc", digest.finalize()));
        if compiled.is_dir() {
            if let Ok(model) = Self::open(&compiled) {return Ok(model);}
            // This directory is a generated model cache, never an app asset.
            std::fs::remove_dir_all(&compiled).map_err(|error| error.to_string())?;
        }
        let staging = tempfile::tempdir_in(directory).map_err(|error| error.to_string())?;
        let package = staging.path().join(source);
        let file_root = if source.ends_with(".mlpackage") {package.as_path()} else {staging.path()};
        for (name, bytes) in files {
            let path = file_root.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(path, bytes).map_err(|error| error.to_string())?;
        }
        let source = package;
        if !source.exists() {return Err("The model source is missing from its package.".into());}
        let source_url = Self::url(&source)?;
        // The synchronous API supports older iOS versions and runs only on this
        // dedicated worker. Core ML compilation is persisted, never done per frame.
        #[allow(deprecated)]
        let compiled_url = unsafe {MLModel::compileModelAtURL_error(&source_url)}
            .map_err(|error| format!("Core ML could not compile the model: {}", error.localizedDescription()))?;
        let manager = NSFileManager::defaultManager();
        let staged_compiled = staging.path().join("compiled.mlmodelc");
        let destination_url = Self::url(&staged_compiled)?;
        manager.copyItemAtURL_toURL_error(&compiled_url, &destination_url)
            .map_err(|error| format!("Could not cache compiled model: {}", error.localizedDescription()))?;
        let _ = manager.removeItemAtURL_error(&compiled_url);
        if let Err(error) = std::fs::rename(&staged_compiled, &compiled) {
            // Another loader may have installed the identical compiled model.
            if !compiled.is_dir() {return Err(error.to_string());}
        }
        Self::open(&compiled)
    }

    fn url(path: &Path) -> Result<Retained<NSURL>, String> {
        let path = path.to_str().ok_or_else(|| "The model cache path is not valid UTF-8.".to_string())?;
        Ok(NSURL::fileURLWithPath(&NSString::from_str(path)))
    }

    fn open(path: &Path) -> Result<Self, String> {
        unsafe {
            let configuration = MLModelConfiguration::new();
            configuration.setComputeUnits(MLComputeUnits::All);
            let url = Self::url(path)?;
            MLModel::modelWithContentsOfURL_configuration_error(&url, &configuration)
                .map(Self)
                .map_err(|error| format!("Core ML could not load the model: {}", error.localizedDescription()))
        }
    }

    fn predict(&self, request: &Prediction) -> Result<Vec<f32>, String> {
        unsafe {
            let shape: Vec<_> = request.shape.iter().map(|&size| NSNumber::new_usize(size)).collect();
            let shape = NSArray::from_retained_slice(&shape);
            let input = MLMultiArray::initWithShape_dataType_error(
                MLMultiArray::alloc(), &shape, MLMultiArrayDataType::Float32,
            ).map_err(|error| format!("Could not allocate model input: {}", error.localizedDescription()))?;
            if usize::try_from(input.count()).ok() != Some(request.values.len()) {
                return Err("Core ML allocated an unexpected input shape.".into());
            }
            // initWithShape promises first-major contiguous storage. The input
            // stays alive and is used exclusively by this native worker.
            #[allow(deprecated)]
            std::ptr::copy_nonoverlapping(request.values.as_ptr(), input.dataPointer().cast::<f32>().as_ptr(), request.values.len());
            let name = NSString::from_str(&request.input);
            let dictionary: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&[&*name], &[&*input as &AnyObject]);
            let features = MLDictionaryFeatureProvider::initWithDictionary_error(
                MLDictionaryFeatureProvider::alloc(), &dictionary,
            ).map_err(|error| format!("Could not create model features: {}", error.localizedDescription()))?;
            let result = self.0.predictionFromFeatures_error(ProtocolObject::from_ref(&*features))
                .map_err(|error| format!("Core ML prediction failed: {}", error.localizedDescription()))?;
            let output = result.featureValueForName(&NSString::from_str(&request.output))
                .and_then(|value| value.multiArrayValue())
                .ok_or_else(|| "The model did not return the requested tensor.".to_string())?;
            let count = usize::try_from(output.count()).map_err(|_| "Invalid model output size.".to_string())?;
            // Indexed reads honor output strides and any float16/32/64 storage.
            // Classifier outputs are small, so this avoids unsafe format assumptions.
            let values: Vec<_> = (0..count).map(|i| output.objectAtIndexedSubscript(i as isize).floatValue()).collect();
            if values.iter().any(|value| !value.is_finite()) {
                return Err("The model returned non-finite values.".into());
            }
            Ok(values)
        }
    }
}
