use crate::{
    accounts::{Account, Accounts},
    login::Runner,
    now,
};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Session,
    Password,
    Email,
    Totp,
    Token,
    Enroll,
    Save,
    Done,
}

pub type Progress = Arc<dyn Fn(Stage) + Send + Sync>;

#[derive(Clone, Serialize, Deserialize)]
pub struct StageEvent {
    pub stage: Stage,
    pub at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Task {
    pub task_id: String,
    pub account_id: i64,
    pub email: String,
    pub status: String,
    pub stage: Stage,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub message: Option<String>,
    pub enrolled_2fa: bool,
    pub events: Vec<StageEvent>,
}

#[derive(Default)]
struct State {
    tasks: Vec<Task>,
}

#[derive(Clone, Default)]
pub struct Tasks {
    state: Arc<Mutex<State>>,
    history: Option<Arc<PathBuf>>,
    stopping: Arc<AtomicBool>,
}

impl Tasks {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(15))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS relogin_tasks(task_id TEXT PRIMARY KEY, started_at INTEGER NOT NULL, payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS manager_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);")?;
        let mut tasks = Vec::new();
        {
            let mut query = conn.prepare(
                "SELECT payload FROM relogin_tasks ORDER BY started_at DESC, rowid DESC LIMIT 100",
            )?;
            for row in query.query_map([], |r| r.get::<_, String>(0))? {
                let mut task: Task = serde_json::from_str(&row?)?;
                if task.status == "running" {
                    task.status = "interrupted".into();
                    task.finished_at = Some(now());
                    task.message = Some("服务重启，任务已中断；不会自动重试".into());
                }
                tasks.push(task);
            }
        }
        tasks.reverse();
        let this = Self {
            state: Arc::new(Mutex::new(State { tasks })),
            history: Some(Arc::new(path.to_owned())),
            stopping: Arc::new(AtomicBool::new(false)),
        };
        for task in this.state.lock().unwrap().tasks.iter() {
            this.persist(task)?;
        }
        Ok(this)
    }
    fn persist(&self, task: &Task) -> Result<()> {
        if let Some(path) = &self.history {
            let conn = Connection::open(path.as_ref())?;
            conn.busy_timeout(std::time::Duration::from_secs(15))?;
            conn.execute("INSERT INTO relogin_tasks(task_id,started_at,payload) VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET payload=excluded.payload",params![task.task_id,task.started_at,serde_json::to_string(task)?])?;
        }
        Ok(())
    }
    pub fn list(&self) -> Vec<Task> {
        self.state
            .lock()
            .unwrap()
            .tasks
            .iter()
            .rev()
            .cloned()
            .collect()
    }
    pub fn shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }
    pub async fn wait_idle(&self) {
        for _ in 0..2500 {
            if !self
                .state
                .lock()
                .unwrap()
                .tasks
                .iter()
                .any(|t| t.status == "running")
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    pub fn latest(&self) -> Option<Task> {
        self.state.lock().unwrap().tasks.last().cloned()
    }
    pub fn get(&self, id: &str) -> Option<Task> {
        self.state
            .lock()
            .unwrap()
            .tasks
            .iter()
            .find(|t| t.task_id == id)
            .cloned()
    }

    pub fn start(
        &self,
        account: Account,
        accounts: Accounts,
        runner: Arc<dyn Runner>,
    ) -> Result<String, Task> {
        let id = uuid::Uuid::new_v4().to_string();
        {
            let mut state = self.state.lock().unwrap();
            if let Some(active) = state.tasks.iter().find(|t| t.status == "running") {
                return Err(active.clone());
            }
            if state.tasks.len() >= 100 {
                state.tasks.remove(0);
            }
            let mut task = Task {
                task_id: id.clone(),
                account_id: account.id,
                email: account.email.clone(),
                status: "running".into(),
                stage: Stage::Session,
                started_at: now(),
                finished_at: None,
                message: None,
                enrolled_2fa: false,
                events: vec![StageEvent {
                    stage: Stage::Session,
                    at: now(),
                }],
            };
            if self.stopping.load(Ordering::SeqCst) || self.persist(&task).is_err() {
                task.status = "failed".into();
                task.message = Some("任务存储不可用或服务正在停止".into());
                return Err(task);
            }
            state.tasks.push(task);
        }
        let progress_store = self.clone();
        let history_failed = Arc::new(AtomicBool::new(false));
        let progress_failed = history_failed.clone();
        let progress_state = self.state.clone();
        let progress_id = id.clone();
        let progress: Progress = Arc::new(move |stage| {
            if let Some(task) = progress_state
                .lock()
                .unwrap()
                .tasks
                .iter_mut()
                .find(|t| t.task_id == progress_id)
            {
                if task.stage != stage {
                    task.stage = stage;
                    task.events.push(StageEvent { stage, at: now() });
                    if progress_store.persist(task).is_err() {
                        progress_failed.store(true, Ordering::SeqCst);
                    }
                    tracing::info!(task_id = %task.task_id, account_id = task.account_id, ?stage, "relogin stage");
                }
            }
        });
        let worker = tokio::spawn(async move {
            let _guard = accounts.lock(account.id).await;
            let reload = accounts.clone();
            let account_id = account.id;
            let expected_email = account.email;
            let account = tokio::task::spawn_blocking(move || reload.get(account_id))
                .await??
                .filter(|a| a.email == expected_email)
                .ok_or_else(|| anyhow::anyhow!("account_not_found"))?;
            let output = runner.run(&account, progress.clone()).await?;
            progress(Stage::Save);
            let enrolled = output.new_totp_secret.is_some();
            tokio::task::spawn_blocking(move || {
                accounts.save_login_for(account.id, &account.email, &output)
            })
            .await
            .map_err(|_| anyhow::anyhow!("账号保存任务失败"))?
            .map_err(|_| anyhow::anyhow!("账号写入失败，请检查数据库权限或锁定状态"))?;
            Ok::<bool, anyhow::Error>(enrolled)
        });
        let state = self.state.clone();
        let finish_id = id.clone();
        let finish_store = self.clone();
        tokio::spawn(async move {
            let result = worker.await;
            let mut state = state.lock().unwrap();
            let task = state
                .tasks
                .iter_mut()
                .find(|t| t.task_id == finish_id)
                .unwrap();
            task.finished_at = Some(now());
            match result {
                Ok(Ok(enrolled)) => {
                    task.status = "succeeded".into();
                    task.stage = Stage::Done;
                    task.enrolled_2fa = enrolled;
                    task.message = Some(
                        if enrolled {
                            "已更新 Access Token、Cookie，并补绑 2FA"
                        } else {
                            "已更新 Access Token 和 Cookie"
                        }
                        .into(),
                    );
                    task.events.push(StageEvent {
                        stage: Stage::Done,
                        at: now(),
                    });
                }
                Ok(Err(err)) => {
                    task.status = "failed".into();
                    task.message = Some(err.to_string());
                }
                Err(_) => {
                    task.status = "failed".into();
                    task.message = Some("重登任务异常结束".into());
                }
            }
            if finish_store.persist(task).is_err() {
                task.status = "failed".into();
                task.message = Some("任务已结束，但历史保存失败；请检查存储".into());
                tracing::error!(task_id=%task.task_id,"history_write_failed");
            } else if history_failed.load(Ordering::SeqCst) {
                tracing::warn!(task_id=%task.task_id,"intermediate_history_write_failed_final_saved");
            }
            tracing::info!(task_id = %task.task_id, account_id = task.account_id, status = %task.status, "relogin finished");
        });
        Ok(id)
    }
}
