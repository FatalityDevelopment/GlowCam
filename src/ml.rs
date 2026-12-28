//! Runs the built-in models with the AI engine that comes with Windows.
//!
//! One thread on purpose. Left alone, the engine keeps every core spinning: the answer comes half a
//! millisecond sooner and costs about twenty times the processor time, which heats up a laptop.

use windows::AI::MachineLearning::{
    LearningModel, LearningModelBinding, LearningModelDevice, LearningModelDeviceKind, LearningModelSession,
    LearningModelSessionOptions, TensorFloat,
};
use windows::Foundation::Collections::IIterable;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
use windows::Win32::System::WinRT::ML::ILearningModelSessionOptionsNative;
use windows::core::{HSTRING, Interface, Result};

pub struct Model {
    session: LearningModelSession,
    input: HSTRING,
    outputs: Vec<HSTRING>,
    shape: Vec<i64>,
}

impl Model {
    /// The outputs come back in the order they are named here.
    pub fn new(onnx: &[u8], shape: &[i64], outputs: &[&str]) -> Result<Self> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(onnx)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        let model = LearningModel::LoadFromStream(&RandomAccessStreamReference::CreateFromStream(&stream)?)?;

        let options = LearningModelSessionOptions::new()?;
        let native: ILearningModelSessionOptionsNative = options.cast()?;
        unsafe { native.SetIntraOpNumThreadsOverride(1)? };
        let device = LearningModelDevice::Create(LearningModelDeviceKind::Cpu)?;
        Ok(Self {
            session: LearningModelSession::CreateFromModelOnDeviceWithSessionOptions(&model, &device, &options)?,
            input: model.InputFeatures()?.GetAt(0)?.Name()?,
            outputs: outputs.iter().map(|name| HSTRING::from(*name)).collect(),
            shape: shape.to_vec(),
        })
    }

    pub fn run(&self, input: &[f32]) -> Result<Vec<Vec<f32>>> {
        let shape: IIterable<i64> = self.shape.clone().into();
        let tensor = TensorFloat::CreateFromArray(&shape, input)?;
        let binding = LearningModelBinding::CreateFromSession(&self.session)?;
        binding.Bind(&self.input, &tensor)?;
        let results = self.session.Evaluate(&binding, &HSTRING::new())?.Outputs()?;
        self.outputs
            .iter()
            .map(|name| {
                let values = results.Lookup(name)?.cast::<TensorFloat>()?.GetAsVectorView()?;
                let mut out = vec![0.0; values.Size()? as usize];
                values.GetMany(0, &mut out)?;
                Ok(out)
            })
            .collect()
    }
}
