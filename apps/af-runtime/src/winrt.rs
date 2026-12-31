use std::{future::IntoFuture, io, marker::PhantomData, rc::Rc, time::Duration};

use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{Result, RuntimeType};
use windows_future::IAsyncOperation;

pub(crate) struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    pub(crate) fn start() -> Result<Self> {
        // SAFETY: 守卫与创建它的线程绑定，每次成功初始化均配对释放。
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 当前线程成功初始化过 WinRT。
        unsafe { RoUninitialize() };
    }
}

struct Pending<T: RuntimeType + 'static>(Option<IAsyncOperation<T>>);

impl<T: RuntimeType + 'static> Drop for Pending<T> {
    fn drop(&mut self) {
        if let Some(operation) = &self.0 {
            let _ = operation.Cancel();
        }
    }
}

pub(crate) async fn wait<T: RuntimeType + 'static>(
    operation: IAsyncOperation<T>,
    budget: Duration,
) -> io::Result<T> {
    let mut pending = Pending(Some(operation.clone()));
    let result = tokio::time::timeout(budget, operation.into_future())
        .await
        .map_err(|_| io::Error::from_raw_os_error(ERROR_TIMEOUT.0 as i32))?;
    pending.0 = None;
    Ok(result?)
}
