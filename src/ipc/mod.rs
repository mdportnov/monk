pub mod peer_cred;
pub mod protocol;

pub use protocol::{
    Envelope, HardModeInfo, ModeDetailPayload, ModeSummary, Request, Response, PROTOCOL_VERSION,
};

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use interprocess::local_socket::tokio::{prelude::*, Stream};
#[cfg(not(windows))]
use interprocess::local_socket::{GenericFilePath, ToFsName};
#[cfg(windows)]
use interprocess::local_socket::{GenericNamespaced, ToNsName};
use tokio_util::codec::{FramedRead, FramedWrite, LengthDelimitedCodec};

#[cfg(not(windows))]
use crate::paths;
use crate::{Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const READ_TIMEOUT: Duration = Duration::from_secs(3);
/// Requests that change state can be slow on a busy machine: they write the
/// config, rewrite the hosts file or end processes. Giving up on them early
/// tells the user something failed when it most likely went through.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);
const HISTORY_TIMEOUT: Duration = Duration::from_secs(10);

fn reply_timeout(req: &Request) -> Duration {
    match req {
        Request::Ping
        | Request::Status
        | Request::List
        | Request::ListModes
        | Request::ModeStats { .. }
        | Request::GetGeneral
        | Request::GetConfig
        | Request::NextScheduled => READ_TIMEOUT,
        Request::History { .. } | Request::ModeDetail { .. } => HISTORY_TIMEOUT,
        _ => WRITE_TIMEOUT,
    }
}

fn socket_name() -> Result<interprocess::local_socket::Name<'static>> {
    #[cfg(windows)]
    {
        r"\\.\pipe\monkd".to_ns_name::<GenericNamespaced>().map_err(|e| Error::Ipc(e.to_string()))
    }
    #[cfg(not(windows))]
    {
        let p = paths::ipc_socket()?;
        p.to_fs_name::<GenericFilePath>().map_err(|e| Error::Ipc(e.to_string()))
    }
}

fn codec() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder().max_frame_length(1024 * 1024).new_codec()
}

/// Turns the daemon's rejection of a request kind it does not know into the
/// thing that actually needs doing. It only ever means one thing: the daemon
/// is running an older binary than the client — on macOS it keeps its own
/// copy under `/usr/local/libexec`, so a CLI upgrade alone leaves it behind.
pub fn explain_rejection(message: String) -> String {
    if message.contains("unknown request kind") {
        crate::i18n::t!("ipc.daemon_outdated", cmd = crate::daemon::install_hint()).to_string()
    } else {
        message
    }
}

pub async fn send(req: &Request) -> Result<Response> {
    let name = socket_name()?;
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, Stream::connect(name))
        .await
        .map_err(|_| Error::DaemonNotRunning)?
        .map_err(|_| Error::DaemonNotRunning)?;
    let (reader, writer) = stream.split();
    let mut sink = FramedWrite::new(writer, codec());
    let mut source = FramedRead::new(reader, codec());

    let env = Envelope { v: PROTOCOL_VERSION, body: req };
    let payload = serde_json::to_vec(&env)?;
    sink.send(payload.into()).await.map_err(|e| Error::Ipc(e.to_string()))?;

    let frame = tokio::time::timeout(reply_timeout(req), source.next())
        .await
        .map_err(|_| Error::Ipc("daemon read timeout".into()))?
        .ok_or_else(|| Error::Ipc("eof before response".into()))?
        .map_err(|e| Error::Ipc(e.to_string()))?;
    let env: Envelope<Response> = serde_json::from_slice(&frame)?;
    if env.v != PROTOCOL_VERSION {
        return Err(Error::Ipc(format!(
            "protocol version mismatch: daemon={}, client={}",
            env.v, PROTOCOL_VERSION
        )));
    }
    Ok(env.body)
}
