//! `dseg flash`: programs a file through the debug server, as one command with one exit
//! status, for scripts and build tools such as west.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::{Args, ValueEnum};
use dseg_api::methods::confirm::{ConfirmList, ConfirmationRequest};
use dseg_api::methods::flash::{AfterFlash, FlashErase, FlashOutcome, FlashProgram};
use dseg_api::methods::job::{JobCancel, JobInfo, JobState, JobWait};
use dseg_api::methods::session::{SessionClose, SessionStatus};
use dseg_api::rpc::RpcClient;
use dseg_api::{
    Addr, ApiError, ApiExt, ApiResult, ClientInfo, ErrorKind, JobHandle, Method, SessionHandle,
};
use serde_json::json;

use crate::server::{Caller, Connect, connect, identify, runtime, stop_signal};
use crate::session::{SessionArgs, absolute, explain};

/// What the target does once the file is programmed.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Then {
    /// Reset and run.
    Run,
    /// Reset and halt at the reset vector.
    ResetHalt,
    /// Stay halted where the flash driver left it.
    Halt,
}

#[derive(Debug, Args)]
pub struct FlashArgs {
    /// The file to program: an ELF, an Intel HEX file, or a raw binary with
    /// --base-address.
    file: PathBuf,
    /// Where a raw binary goes, such as 0x60020000. ELF and Intel HEX files carry their own
    /// addresses.
    #[arg(long, value_parser = parse_address)]
    base_address: Option<Addr>,
    /// Erase all of the chip's flash first. Otherwise only the sectors the file touches are
    /// erased.
    #[arg(long)]
    erase: bool,
    /// What the target does afterwards.
    #[arg(long, value_enum, default_value = "run")]
    then: Then,
    #[command(flatten)]
    target: SessionArgs,
    #[command(flatten)]
    caller: Caller,
    #[command(flatten)]
    daemon: Connect,
}

pub fn run(args: FlashArgs) -> Result<ExitCode, String> {
    let (kind, name) = args.caller.identity()?;
    runtime()?.block_on(async move {
        let client = connect(&args.daemon).await?;
        identify(&client, kind, &name).await?;
        let me = Arc::new(ClientInfo::new(dseg_api::rpc::next_client_id(), name, kind));
        let opened = client
            .invoke(me.clone(), args.target.open(None)?)
            .await
            .map_err(explain)?;
        println!("{}", opened.summary);
        let flasher = Flasher {
            client,
            me,
            session: opened.data.session,
            job: Mutex::new(None),
        };
        let done = tokio::select! {
            r = flasher.flash(&args) => r.map_err(explain),
            () = stop_signal() => Err(flasher.cancel().await),
        };
        if opened.data.opened {
            // Once flash was being changed, the firmware runs only if all went well.
            let run = flasher.job().is_none() || (done.is_ok() && matches!(args.then, Then::Run));
            flasher.close(run).await;
        }
        println!("{}", done?);
        Ok(ExitCode::SUCCESS)
    })
}

/// Programs a file in a session, as jobs of the debug server.
struct Flasher {
    client: RpcClient,
    me: Arc<ClientInfo>,
    session: SessionHandle,
    /// The last job started.
    job: Mutex<Option<JobHandle>>,
}

impl Flasher {
    /// Erases if asked, programs the file, and returns what happened, in words.
    async fn flash(&self, args: &FlashArgs) -> ApiResult<String> {
        let session = Some(self.session);
        if args.erase {
            let erased = self
                .run(&FlashErase {
                    session,
                    all: true,
                    wait_ms: 0,
                    ..Default::default()
                })
                .await?;
            println!("{erased}");
        }
        self.run(&FlashProgram {
            session,
            image: Some(absolute(&args.file)),
            base_address: args.base_address,
            then: match args.then {
                Then::Run => AfterFlash::Run,
                Then::ResetHalt => AfterFlash::ResetHalt,
                Then::Halt => AfterFlash::Halt,
            },
            wait_ms: 0,
            ..Default::default()
        })
        .await
    }

    /// Starts a flash job and waits for it to end, showing its progress on a terminal.
    async fn run<M: Method>(&self, method: &M) -> ApiResult<String> {
        let job = self.start(method).await?;
        *self.job.lock().unwrap_or_else(|p| p.into_inner()) = Some(job);
        let mut progress = ProgressLine::default();
        loop {
            let reply = self
                .client
                .invoke(
                    self.me.clone(),
                    JobWait {
                        job,
                        timeout_ms: 200,
                    },
                )
                .await?;
            let info: JobInfo = reply.data;
            match info.job_state {
                JobState::Running => {
                    if let Some(p) = &info.progress {
                        progress.show(&format!("{} {:.0}%", p.stage, p.fraction * 100.0));
                    }
                }
                JobState::Done => return Ok(reply.summary),
                JobState::Failed | JobState::Cancelled => {
                    return Err(info
                        .error
                        .unwrap_or_else(|| ApiError::new(ErrorKind::Internal, reply.summary)));
                }
            }
        }
    }

    /// Starts the job, first waiting for a person's confirmation if it needs one.
    async fn start<M: Method>(&self, method: &M) -> ApiResult<JobHandle> {
        let mut params =
            serde_json::to_value(method).map_err(|e| ApiError::internal(e.to_string()))?;
        loop {
            let error = match self.client.request(M::NAME, params.clone()).await {
                Ok(answer) => {
                    return serde_json::from_value::<FlashOutcome>(answer)
                        .map(|o| o.job)
                        .map_err(|e| ApiError::internal(e.to_string()));
                }
                Err(e) => e,
            };
            let request = match &error.details {
                Some(details) if error.kind == ErrorKind::ConfirmationRequired => {
                    serde_json::from_value::<ConfirmationRequest>(details.clone())
                        .map_err(|e| ApiError::internal(e.to_string()))?
                }
                _ => return Err(error),
            };
            let handle = request.confirmation;
            eprintln!("dseg flash: {}", error.message);
            eprintln!(
                "dseg flash: waiting up to {} s for a person to run `dseg confirm {handle}` at a \
                 terminal, or to answer in the app",
                request.expires_in_s
            );
            self.decided(&request).await?;
            params["_meta"] = json!({"confirmation": handle});
        }
    }

    /// Waits until `request` is granted, refused or expired.
    async fn decided(&self, request: &ConfirmationRequest) -> ApiResult<()> {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let list = self
                .client
                .invoke(self.me.clone(), ConfirmList {})
                .await?
                .data
                .pending;
            if !list.iter().any(|c| c.confirmation == request.confirmation) {
                return Ok(());
            }
        }
    }

    fn job(&self) -> Option<JobHandle> {
        *self.job.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Stops the job that is running, and returns what that means for the target.
    async fn cancel(&self) -> String {
        let Some(job) = self.job() else {
            return "interrupted before anything was programmed".into();
        };
        match self.client.invoke(self.me.clone(), JobCancel { job }).await {
            Ok(_) => "interrupted; flash may be partly programmed".into(),
            Err(e) => format!(
                "interrupted, but the flashing could not be stopped: {}",
                e.message
            ),
        }
    }

    /// Closes the session, unless another client has joined it meanwhile.
    async fn close(&self, resume: bool) {
        let session = Some(self.session);
        let status = self
            .client
            .invoke(self.me.clone(), SessionStatus { session })
            .await;
        if status.is_ok_and(|s| s.data.clients.len() > 1) {
            return;
        }
        if let Err(e) = self
            .client
            .invoke(self.me.clone(), SessionClose { session, resume })
            .await
        {
            eprintln!(
                "dseg flash: could not close {}: {}",
                self.session, e.message
            );
        }
    }
}

/// One line on a terminal that is written over as the work advances.
#[derive(Default)]
struct ProgressLine {
    shown: usize,
}

impl ProgressLine {
    fn show(&mut self, text: &str) {
        if std::io::stderr().is_terminal() {
            eprint!("\r{text:<width$}", width = self.shown);
            let _ = std::io::stderr().flush();
            self.shown = text.len();
        }
    }
}

impl Drop for ProgressLine {
    fn drop(&mut self) {
        if self.shown > 0 {
            eprint!("\r{:width$}\r", "", width = self.shown);
        }
    }
}

fn parse_address(text: &str) -> Result<Addr, String> {
    dseg_api::values::parse_int(text)
        .map(Addr)
        .ok_or_else(|| "give an address such as 0x60020000".into())
}
