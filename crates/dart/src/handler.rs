//! Runs the calls as flutter_rust_bridge does, but a panic says where it was.
use flutter_rust_bridge::for_generated::{TaskContext, TaskInfo, TaskRetFutTrait};
use flutter_rust_bridge::{
    BaseCodec, Dart2RustMessageSse, DartAbi, DartFnFuture, DartOpaque, DefaultHandler, Handler, Rust2DartMessageTrait, SimpleThreadPool,
};
use mindoodb_core::crash::{placed, watch};
use std::future::Future;

pub struct Placed(DefaultHandler<SimpleThreadPool>);
impl Default for Placed {
    fn default() -> Self {
        watch();
        Self(DefaultHandler::new_simple(Default::default()))
    }
}
impl Handler for Placed {
    fn wrap_normal<C, Prepare, Task>(&self, info: TaskInfo, prepare: Prepare)
    where
        Prepare: FnOnce() -> Task,
        Task: FnOnce(TaskContext) -> Result<C::Message, C::Message> + Send + 'static,
        C: BaseCodec,
    {
        self.0.wrap_normal::<C, _, _>(info, || {
            let task = prepare();
            move |context| placed(|| task(context))
        })
    }
    fn wrap_sync<C, Task>(&self, info: TaskInfo, task: Task) -> <C::Message as Rust2DartMessageTrait>::WireSyncRust2DartType
    where
        Task: FnOnce() -> Result<C::Message, C::Message>,
        C: BaseCodec,
    {
        self.0.wrap_sync::<C, _>(info, || placed(task))
    }
    /// There are none.
    fn wrap_async<C, Prepare, Task, Running>(&self, info: TaskInfo, prepare: Prepare)
    where
        Prepare: FnOnce() -> Task,
        Task: FnOnce(TaskContext) -> Running + Send + 'static,
        Running: Future<Output = Result<C::Message, C::Message>> + TaskRetFutTrait,
        C: BaseCodec,
    {
        self.0.wrap_async::<C, _, _, _>(info, prepare)
    }
    fn dart_fn_invoke(&self, function: DartOpaque, args: Vec<DartAbi>) -> DartFnFuture<Dart2RustMessageSse> {
        self.0.dart_fn_invoke(function, args)
    }
    fn dart_fn_handle_output(&self, call: i32, message: Dart2RustMessageSse) {
        self.0.dart_fn_handle_output(call, message)
    }
}
