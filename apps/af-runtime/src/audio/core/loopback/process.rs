//! 激活跨端点的 WASAPI 进程树环回，完成通知只唤醒原生工作线程。

use std::mem::{ManuallyDrop, size_of};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::Arc;

use windows::Win32::Foundation::{E_UNEXPECTED, HANDLE};
use windows::Win32::Media::Audio::{
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioClient, PROCESS_LOOPBACK_MODE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, IAgileObject, IAgileObject_Impl};
use windows::Win32::System::Threading::SetEvent;
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Interface, Ref, Result};
use windows_core::implement;

use super::{Request, create_event, wait_event};

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Completion {
    event: Arc<OwnedHandle>,
    // Windows 在激活完成前持有回调，Arc 共享参数内存与回调一起存活。
    _params: Arc<AUDIOCLIENT_ACTIVATION_PARAMS>,
}

impl IAgileObject_Impl for Completion_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        // SAFETY: 回调持有事件，跨线程只调用 SetEvent。
        unsafe { SetEvent(HANDLE(self.event.as_raw_handle())) }
    }
}

pub(super) fn activate(
    pid: u32,
    mode: PROCESS_LOOPBACK_MODE,
    request: &Request<'_>,
) -> Result<IAudioClient> {
    request.check()?;
    let event = Arc::new(create_event()?);
    let params = Arc::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: mode,
            },
        },
    });
    // BLOB 只读借用回调持有的 Arc 堆内存，禁止 PROPVARIANT 析构时由 COM 分配器释放它。
    let input = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: Arc::as_ptr(&params).cast_mut().cast(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let handler: IActivateAudioInterfaceCompletionHandler = Completion {
        event: Arc::clone(&event),
        _params: params,
    }
    .into();
    // SAFETY: 当前 MTA 已初始化。Arc 无 Unique/noalias 重标记，参数地址与共享 provenance 在移入 COM 回调后保持稳定。
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*input),
            &handler,
        )?
    };
    loop {
        request.check()?;
        if wait_event(&event)? {
            break;
        }
    }
    request.check()?;
    let mut status = E_UNEXPECTED;
    let mut client = None;
    // SAFETY: 已收到完成通知，接口与状态输出有效，由当前 MTA 接管结果。
    unsafe { operation.GetActivateResult(&mut status, &mut client)? };
    status.ok()?;
    client.ok_or(E_UNEXPECTED)?.cast()
}
