use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{paths, Error, Result};

pub const AUDIT_FILE: &str = "audit.sqlite3";
pub const LEGACY_AUDIT_FILE: &str = "audit.log";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {
    SessionStarted,
    SessionCompleted,
    SessionExtended,
    SessionPanicked,
    /// A soft session the user stopped by hand before it ran out.
    SessionStopped,
    PanicRequested,
    PanicCancelled,
    StopDenied,
    UninstallDenied,
    ResetDenied,
    TamperDetected,
    TamperPenalty,
    HostsRepaired,
    DaemonRestarted,
    ClockAnomaly,
    SessionReconstructed,
    HostsApplyFailed,
    /// 10+ consecutive HostsApplyFailed events; blocker is now refusing new
    /// sessions until a Repaired event lands.
    BlockerDegraded,
    /// Crossing back from BlockerDegraded → healthy.
    BlockerRecovered,
    ScheduleFired,
    ScheduleSkipped,
}

impl AuditKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::SessionStarted => "session_started",
            Self::SessionCompleted => "session_completed",
            Self::SessionExtended => "session_extended",
            Self::SessionPanicked => "session_panicked",
            Self::SessionStopped => "session_stopped",
            Self::PanicRequested => "panic_requested",
            Self::PanicCancelled => "panic_cancelled",
            Self::StopDenied => "stop_denied",
            Self::UninstallDenied => "uninstall_denied",
            Self::ResetDenied => "reset_denied",
            Self::TamperDetected => "tamper_detected",
            Self::TamperPenalty => "tamper_penalty",
            Self::HostsRepaired => "hosts_repaired",
            Self::DaemonRestarted => "daemon_restarted",
            Self::ClockAnomaly => "clock_anomaly",
            Self::SessionReconstructed => "session_reconstructed",
            Self::HostsApplyFailed => "hosts_apply_failed",
            Self::BlockerDegraded => "blocker_degraded",
            Self::BlockerRecovered => "blocker_recovered",
            Self::ScheduleFired => "schedule_fired",
            Self::ScheduleSkipped => "schedule_skipped",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "session_started" => Self::SessionStarted,
            "session_completed" => Self::SessionCompleted,
            "session_extended" => Self::SessionExtended,
            "session_panicked" => Self::SessionPanicked,
            "session_stopped" => Self::SessionStopped,
            "panic_requested" => Self::PanicRequested,
            "panic_cancelled" => Self::PanicCancelled,
            "stop_denied" => Self::StopDenied,
            "uninstall_denied" => Self::UninstallDenied,
            "reset_denied" => Self::ResetDenied,
            "tamper_detected" => Self::TamperDetected,
            "tamper_penalty" => Self::TamperPenalty,
            "hosts_repaired" => Self::HostsRepaired,
            "daemon_restarted" => Self::DaemonRestarted,
            "clock_anomaly" => Self::ClockAnomaly,
            "session_reconstructed" => Self::SessionReconstructed,
            "hosts_apply_failed" => Self::HostsApplyFailed,
            "blocker_degraded" => Self::BlockerDegraded,
            "blocker_recovered" => Self::BlockerRecovered,
            "schedule_fired" => Self::ScheduleFired,
            "schedule_skipped" => Self::ScheduleSkipped,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub at: DateTime<Utc>,
    pub kind: AuditKind,
    pub session_id: Option<Uuid>,
    pub message: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub extra: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct AuditLog {
    path: PathBuf,
    conn: Arc<Mutex<Connection>>,
}

impl AuditLog {
    pub fn new() -> Result<Self> {
        let path = paths::data_dir()?.join(AUDIT_FILE);
        Self::open(path)
    }

    pub fn with_path(path: PathBuf) -> Self {
        Self::open(path).expect("open audit sqlite in tests")
    }

    fn open(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs_err::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS audit_events (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                at          TEXT    NOT NULL,
                kind        TEXT    NOT NULL,
                session_id  TEXT,
                message     TEXT    NOT NULL,
                extra       TEXT    NOT NULL DEFAULT 'null'
            );
            CREATE INDEX IF NOT EXISTS idx_audit_at         ON audit_events(at);
            CREATE INDEX IF NOT EXISTS idx_audit_kind_at    ON audit_events(kind, at);
            CREATE INDEX IF NOT EXISTS idx_audit_session_id ON audit_events(session_id);
            "#,
        )?;
        let log = Self { path, conn: Arc::new(Mutex::new(conn)) };
        log.migrate_legacy_jsonl();
        Ok(log)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, kind: AuditKind, session_id: Option<Uuid>, message: &str) {
        self.append_with(kind, session_id, message, serde_json::Value::Null);
    }

    pub fn append_with(
        &self,
        kind: AuditKind,
        session_id: Option<Uuid>,
        message: &str,
        extra: serde_json::Value,
    ) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let audit = self.clone();
            let message = message.to_string();
            handle.spawn(async move {
                if let Err(e) = audit.insert(kind, session_id, &message, &extra).await {
                    tracing::warn!(?e, "audit write failed");
                }
            });
        } else {
            let at = chrono::Utc::now().to_rfc3339();
            let sid = session_id.map(|id| id.to_string());
            let extra_s = serde_json::to_string(&extra).unwrap_or_else(|_| "null".into());
            let conn = self.conn.lock();
            if let Err(e) = conn.execute(
                "INSERT INTO audit_events(at, kind, session_id, message, extra) VALUES (?, ?, ?, ?, ?)",
                rusqlite::params![at, kind.as_str(), sid, message, extra_s],
            ) {
                tracing::warn!(?e, "audit write failed");
            }
        }
    }

    pub async fn append_async(&self, kind: AuditKind, session_id: Option<Uuid>, message: &str) {
        self.append_with_async(kind, session_id, message, serde_json::Value::Null).await;
    }

    pub async fn append_with_async(
        &self,
        kind: AuditKind,
        session_id: Option<Uuid>,
        message: &str,
        extra: serde_json::Value,
    ) {
        if let Err(e) = self.insert(kind, session_id, message, &extra).await {
            tracing::warn!(?e, "audit write failed");
        }
    }

    async fn insert(
        &self,
        kind: AuditKind,
        session_id: Option<Uuid>,
        message: &str,
        extra: &serde_json::Value,
    ) -> Result<()> {
        let at = Utc::now().to_rfc3339();
        let sid = session_id.map(|id| id.to_string());
        let extra_s = serde_json::to_string(extra).map_err(Error::from)?;
        let conn = self.conn.clone();
        let kind_str = kind.as_str().to_string();
        let message = message.to_string();

        tokio::task::spawn_blocking(move || {
            let conn = conn.lock();
            conn.execute(
                "INSERT INTO audit_events(at, kind, session_id, message, extra) VALUES (?, ?, ?, ?, ?)",
                params![at, kind_str, sid, message, extra_s],
            )
        }).await.map_err(|e| Error::Io(std::io::Error::other(e)))??;
        Ok(())
    }

    pub fn last_open_session_start(&self) -> Result<Option<AuditEvent>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT at, kind, session_id, message, extra FROM audit_events
             WHERE kind = 'session_started'
               AND session_id IS NOT NULL
               AND session_id NOT IN (
                   SELECT session_id FROM audit_events
                   WHERE kind IN ('session_completed', 'session_panicked', 'session_stopped')
                     AND session_id IS NOT NULL
               )
             ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map([], row_to_event)?;
        match rows.next() {
            Some(Ok(Some(e))) => Ok(Some(e)),
            _ => Ok(None),
        }
    }

    pub async fn last_open_session_start_async(&self) -> Result<Option<AuditEvent>> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let conn = conn.lock();
            let mut stmt = conn.prepare(
                "SELECT at, kind, session_id, message, extra FROM audit_events
                 WHERE kind = 'session_started'
                   AND session_id IS NOT NULL
                   AND session_id NOT IN (
                       SELECT session_id FROM audit_events
                       WHERE kind IN ('session_completed', 'session_panicked', 'session_stopped')
                         AND session_id IS NOT NULL
                   )
                 ORDER BY id DESC LIMIT 1",
            )?;
            let mut rows = stmt.query_map([], row_to_event)?;
            match rows.next() {
                Some(Ok(Some(e))) => Ok(Some(e)),
                _ => Ok(None),
            }
        })
        .await
        .map_err(|e| Error::Io(std::io::Error::other(e)))?
    }

    /// Events stamped in `[since, until)`, oldest first. Stamps are RFC 3339
    /// in UTC, so text order is time order and the `at` index serves it.
    pub fn read_range(
        &self,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<Vec<AuditEvent>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT at, kind, session_id, message, extra FROM audit_events \
             WHERE at >= ?1 AND at < ?2 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([since.to_rfc3339(), until.to_rfc3339()], row_to_event)?;
        let mut out = Vec::new();
        for r in rows {
            if let Some(e) = r? {
                out.push(e);
            }
        }
        Ok(out)
    }

    pub fn read_all(&self) -> Result<Vec<AuditEvent>> {
        self.read_all_with_limit(500)
    }

    pub fn read_all_with_limit(&self, limit: usize) -> Result<Vec<AuditEvent>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT at, kind, session_id, message, extra FROM audit_events ORDER BY id ASC LIMIT ?",
        )?;
        let rows = stmt.query_map([limit], row_to_event)?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(Some(e)) = r {
                out.push(e);
            }
        }
        Ok(out)
    }

    pub async fn read_all_async(&self) -> Result<Vec<AuditEvent>> {
        self.read_all_with_limit_async(500).await
    }

    pub async fn read_all_with_limit_async(&self, limit: usize) -> Result<Vec<AuditEvent>> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let conn = conn.lock();
            let mut stmt = conn.prepare(
                "SELECT at, kind, session_id, message, extra FROM audit_events ORDER BY id ASC LIMIT ?",
            )?;
            let rows = stmt.query_map([limit], row_to_event)?;
            let mut out = Vec::new();
            for r in rows {
                if let Ok(Some(e)) = r {
                    out.push(e);
                }
            }
            Ok::<Vec<AuditEvent>, crate::Error>(out)
        }).await.map_err(|e| Error::Io(std::io::Error::other(e)))?
    }

    pub fn prune(&self, older_than_days: u32) -> Result<u64> {
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM audit_events WHERE at < datetime('now', printf('-%d days', ?))",
            params![older_than_days],
        )?;
        Ok(deleted as u64)
    }

    fn migrate_legacy_jsonl(&self) {
        let Some(dir) = self.path.parent() else { return };
        let legacy = dir.join(LEGACY_AUDIT_FILE);
        if !legacy.exists() {
            return;
        }
        let raw = match fs_err::read_to_string(&legacy) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(?e, "legacy audit read failed");
                return;
            }
        };
        let conn = self.conn.lock();
        let tx = match conn.unchecked_transaction() {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(?e, "legacy audit tx failed");
                return;
            }
        };
        let mut imported = 0usize;
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(event) = serde_json::from_str::<AuditEvent>(line) else { continue };
            let sid = event.session_id.map(|id| id.to_string());
            let extra = serde_json::to_string(&event.extra).unwrap_or_else(|_| "null".into());
            if tx
                .execute(
                    "INSERT INTO audit_events(at, kind, session_id, message, extra) VALUES (?, ?, ?, ?, ?)",
                    params![event.at.to_rfc3339(), event.kind.as_str(), sid, event.message, extra],
                )
                .is_ok()
            {
                imported += 1;
            }
        }
        if let Err(e) = tx.commit() {
            tracing::warn!(?e, "legacy audit commit failed");
            return;
        }
        let backup = dir.join(format!("{LEGACY_AUDIT_FILE}.bak"));
        let _ = fs_err::rename(&legacy, &backup);
        tracing::info!(imported, "migrated legacy audit log");
    }
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<AuditEvent>> {
    let at: String = row.get(0)?;
    let kind_s: String = row.get(1)?;
    let sid: Option<String> = row.get(2)?;
    let message: String = row.get(3)?;
    let extra_s: String = row.get(4)?;
    let at = DateTime::parse_from_rfc3339(&at).map(|d| d.with_timezone(&Utc));
    let (Ok(at), Some(kind)) = (at, AuditKind::from_str(&kind_s)) else {
        return Ok(None);
    };
    let session_id = sid.and_then(|s| Uuid::parse_str(&s).ok());
    let extra = serde_json::from_str(&extra_s).unwrap_or(serde_json::Value::Null);
    Ok(Some(AuditEvent { at, kind, session_id, message, extra }))
}

pub mod stats {
    use std::time::Duration;

    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Serialize};

    use super::{AuditEvent, AuditKind};
    use crate::config::Limits;

    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    pub struct ModeStats {
        #[serde(with = "crate::audit::stats::dur_ms")]
        pub used_24h: Duration,
        pub last_completed_at: Option<DateTime<Utc>>,
        #[serde(default, with = "crate::audit::stats::dur_ms_opt")]
        pub cooldown_remaining: Option<Duration>,
        #[serde(default, with = "crate::audit::stats::dur_ms_opt")]
        pub daily_cap_remaining: Option<Duration>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DayUsage {
        pub date: String,
        #[serde(with = "crate::audit::stats::dur_ms")]
        pub total: Duration,
    }

    /// How a session ended, as far as the log can tell.
    #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum SessionOutcome {
        /// Ran its full time.
        Completed,
        /// Stopped by hand before the end.
        Stopped,
        /// Released through the emergency exit.
        Emergency,
        /// Still going.
        Running,
        /// Started but never closed in the log (the service went away).
        Unknown,
    }

    /// One focus session, rebuilt from its log events.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SessionRecord {
        pub profile: String,
        pub started_at: DateTime<Utc>,
        /// Planned length, extensions included.
        pub planned_ms: u64,
        /// Time actually spent blocked, from the start.
        pub focused_ms: u64,
        pub hard: bool,
        pub outcome: SessionOutcome,
    }

    /// Rebuilds the sessions whose focused time touches `[since, until)`.
    /// `events` must reach back far enough to hold their starts; a close
    /// whose start is missing is dropped rather than guessed.
    pub fn sessions(
        events: &[AuditEvent],
        since: DateTime<Utc>,
        until: DateTime<Utc>,
        now: DateTime<Utc>,
        active: Option<uuid::Uuid>,
    ) -> Vec<SessionRecord> {
        use std::collections::HashMap;
        let ms = |e: &AuditEvent, key: &str| e.extra.get(key).and_then(|v| v.as_u64());
        let elapsed = |from: DateTime<Utc>, to: DateTime<Utc>| {
            u64::try_from(to.signed_duration_since(from).num_milliseconds()).unwrap_or(0)
        };
        let mut open: HashMap<uuid::Uuid, SessionRecord> = HashMap::new();
        let mut closed: Vec<SessionRecord> = Vec::new();
        for e in events {
            let Some(id) = e.session_id else { continue };
            match e.kind {
                AuditKind::SessionStarted => {
                    open.insert(
                        id,
                        SessionRecord {
                            profile: e.message.clone(),
                            started_at: e.at,
                            planned_ms: ms(e, "duration_ms").unwrap_or(0),
                            focused_ms: 0,
                            hard: e
                                .extra
                                .get("hard_mode")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false),
                            outcome: SessionOutcome::Unknown,
                        },
                    );
                }
                AuditKind::SessionExtended => {
                    if let (Some(r), Some(total)) = (open.get_mut(&id), ms(e, "duration_ms")) {
                        r.planned_ms = total;
                    }
                }
                AuditKind::SessionCompleted
                | AuditKind::SessionStopped
                | AuditKind::SessionPanicked => {
                    let Some(mut r) = open.remove(&id) else { continue };
                    let wall = elapsed(r.started_at, e.at);
                    match e.kind {
                        AuditKind::SessionCompleted => {
                            r.planned_ms = ms(e, "duration_ms").unwrap_or(r.planned_ms);
                            r.focused_ms = r.planned_ms;
                            r.outcome = SessionOutcome::Completed;
                        }
                        AuditKind::SessionStopped => {
                            r.planned_ms = ms(e, "duration_ms").unwrap_or(r.planned_ms);
                            r.focused_ms = ms(e, "progressed_ms").unwrap_or(wall).min(r.planned_ms);
                            r.outcome = SessionOutcome::Stopped;
                        }
                        _ => {
                            r.focused_ms = wall.min(r.planned_ms);
                            r.outcome = SessionOutcome::Emergency;
                        }
                    }
                    closed.push(r);
                }
                _ => {}
            }
        }
        for (id, mut r) in open {
            r.focused_ms = elapsed(r.started_at, now).min(r.planned_ms);
            r.outcome =
                if active == Some(id) { SessionOutcome::Running } else { SessionOutcome::Unknown };
            closed.push(r);
        }
        closed.retain(|r| {
            let end = r.started_at
                + chrono::Duration::milliseconds(
                    i64::try_from(r.focused_ms).unwrap_or(i64::MAX / 2),
                );
            r.started_at < until && (end > since || (r.started_at >= since && r.focused_ms == 0))
        });
        closed.sort_by_key(|r| r.started_at);
        closed
    }

    /// A session that ended before its time: stopped by hand or released
    /// through panic. Cooldown is measured from these, never from a session
    /// that ran out — sitting a block through is not something to ration.
    fn is_early_exit(e: &AuditEvent, mode: &str) -> bool {
        let profile = e.extra.get("profile").and_then(|v| v.as_str());
        match e.kind {
            AuditKind::SessionStopped => e.message == mode,
            AuditKind::SessionPanicked => profile == Some(mode),
            _ => false,
        }
    }

    pub fn daily_usage(
        events: &[AuditEvent],
        mode: &str,
        days: u32,
        now: DateTime<Utc>,
    ) -> Vec<DayUsage> {
        use std::collections::BTreeMap;
        let today = now.date_naive();
        let start = today - chrono::Duration::days(i64::from(days.saturating_sub(1)));
        let mut map: BTreeMap<chrono::NaiveDate, Duration> = BTreeMap::new();
        let mut cursor = start;
        while cursor <= today {
            map.insert(cursor, Duration::ZERO);
            cursor += chrono::Duration::days(1);
        }
        for e in events {
            if e.kind != AuditKind::SessionCompleted || e.message != mode {
                continue;
            }
            let d = e.at.date_naive();
            if d < start || d > today {
                continue;
            }
            let ms = e.extra.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0);
            let slot = map.entry(d).or_insert(Duration::ZERO);
            *slot = slot.saturating_add(Duration::from_millis(ms));
        }
        map.into_iter()
            .map(|(d, total)| DayUsage { date: d.format("%m-%d").to_string(), total })
            .collect()
    }

    pub fn mode_stats(
        events: &[AuditEvent],
        mode: &str,
        limits: &Limits,
        now: DateTime<Utc>,
    ) -> ModeStats {
        let since = now - chrono::Duration::hours(24);
        let mut used_24h = Duration::ZERO;
        let mut last_completed_at: Option<DateTime<Utc>> = None;
        let mut last_early_exit_at: Option<DateTime<Utc>> = None;
        for e in events {
            if is_early_exit(e, mode) && last_early_exit_at.is_none_or(|prev| e.at > prev) {
                last_early_exit_at = Some(e.at);
            }
            if e.kind != AuditKind::SessionCompleted || e.message != mode || e.at < since {
                continue;
            }
            let ms = e.extra.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0);
            used_24h = used_24h.saturating_add(Duration::from_millis(ms));
            last_completed_at = Some(match last_completed_at {
                Some(prev) if prev > e.at => prev,
                _ => e.at,
            });
        }
        let cooldown_remaining = match (limits.cooldown, last_early_exit_at) {
            (Some(cd), Some(last)) => {
                let elapsed = now.signed_duration_since(last);
                let cd_chrono =
                    chrono::Duration::from_std(cd).unwrap_or_else(|_| chrono::Duration::zero());
                if elapsed < cd_chrono {
                    (cd_chrono - elapsed).to_std().ok()
                } else {
                    None
                }
            }
            _ => None,
        };
        let daily_cap_remaining = limits.daily_cap.map(|cap| cap.saturating_sub(used_24h));
        ModeStats { used_24h, last_completed_at, cooldown_remaining, daily_cap_remaining }
    }

    pub(crate) mod dur_ms {
        use serde::{Deserialize, Deserializer, Serializer};
        use std::time::Duration;
        pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_u64(d.as_millis() as u64)
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
            Ok(Duration::from_millis(u64::deserialize(d)?))
        }
    }

    pub(crate) mod dur_ms_opt {
        use serde::{Deserialize, Deserializer, Serializer};
        use std::time::Duration;
        pub fn serialize<S: Serializer>(d: &Option<Duration>, s: S) -> Result<S::Ok, S::Error> {
            match d {
                Some(v) => s.serialize_u64(v.as_millis() as u64),
                None => s.serialize_none(),
            }
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
            Ok(Option::<u64>::deserialize(d)?.map(Duration::from_millis))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: AuditKind, message: &str, extra: serde_json::Value, ago_min: i64) -> AuditEvent {
        AuditEvent {
            at: Utc::now() - chrono::Duration::minutes(ago_min),
            kind,
            session_id: Some(Uuid::new_v4()),
            message: message.into(),
            extra,
        }
    }

    fn cooldown_10m() -> crate::config::Limits {
        crate::config::Limits {
            cooldown: Some(std::time::Duration::from_secs(600)),
            ..Default::default()
        }
    }

    #[test]
    fn completed_session_does_not_start_cooldown() {
        let events = vec![ev(
            AuditKind::SessionCompleted,
            "p",
            serde_json::json!({ "duration_ms": 1_800_000 }),
            1,
        )];
        let st = stats::mode_stats(&events, "p", &cooldown_10m(), Utc::now());
        assert!(st.cooldown_remaining.is_none());
    }

    #[test]
    fn early_stop_starts_cooldown_for_its_profile_only() {
        let events = vec![ev(AuditKind::SessionStopped, "p", serde_json::Value::Null, 3)];
        let st = stats::mode_stats(&events, "p", &cooldown_10m(), Utc::now());
        let rem = st.cooldown_remaining.unwrap();
        assert!(rem.as_secs() > 6 * 60 && rem.as_secs() <= 7 * 60);
        let other = stats::mode_stats(&events, "q", &cooldown_10m(), Utc::now());
        assert!(other.cooldown_remaining.is_none());
    }

    #[test]
    fn panic_release_counts_as_early_exit() {
        let events = vec![ev(
            AuditKind::SessionPanicked,
            "panic released",
            serde_json::json!({ "profile": "p" }),
            2,
        )];
        let st = stats::mode_stats(&events, "p", &cooldown_10m(), Utc::now());
        assert!(st.cooldown_remaining.is_some());
    }

    #[test]
    fn stopped_session_is_not_reconstructed() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::with_path(dir.path().join(AUDIT_FILE));
        let id = Uuid::new_v4();
        log.append(AuditKind::SessionStarted, Some(id), "a");
        log.append(AuditKind::SessionStopped, Some(id), "a");
        assert!(log.last_open_session_start().unwrap().is_none());
    }

    #[test]
    fn append_and_read_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::with_path(dir.path().join(AUDIT_FILE));
        log.append(AuditKind::SessionStarted, Some(Uuid::nil()), "start");
        log.append(AuditKind::StopDenied, Some(Uuid::nil()), "denied");
        let events = log.read_all().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, AuditKind::SessionStarted);
        assert_eq!(events[1].kind, AuditKind::StopDenied);
    }

    #[test]
    fn last_open_session_start_skips_closed() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::with_path(dir.path().join(AUDIT_FILE));
        let closed = Uuid::new_v4();
        let open = Uuid::new_v4();
        log.append(AuditKind::SessionStarted, Some(closed), "a");
        log.append(AuditKind::SessionCompleted, Some(closed), "a");
        log.append(AuditKind::SessionStarted, Some(open), "b");
        let found = log.last_open_session_start().unwrap().unwrap();
        assert_eq!(found.session_id, Some(open));
    }

    #[test]
    fn last_open_session_start_none_when_all_closed() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::with_path(dir.path().join(AUDIT_FILE));
        let id = Uuid::new_v4();
        log.append(AuditKind::SessionStarted, Some(id), "a");
        log.append(AuditKind::SessionPanicked, Some(id), "a");
        assert!(log.last_open_session_start().unwrap().is_none());
    }

    #[test]
    fn migrates_legacy_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join(LEGACY_AUDIT_FILE);
        let event = AuditEvent {
            at: Utc::now(),
            kind: AuditKind::SessionCompleted,
            session_id: Some(Uuid::nil()),
            message: "deepwork".into(),
            extra: serde_json::json!({"duration_ms": 1500_u64}),
        };
        fs_err::write(&legacy, format!("{}\n", serde_json::to_string(&event).unwrap())).unwrap();
        let log = AuditLog::with_path(dir.path().join(AUDIT_FILE));
        let events = log.read_all().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].message, "deepwork");
        assert!(!legacy.exists());
    }

    #[test]
    fn prune_deletes_old_records() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::with_path(dir.path().join(AUDIT_FILE));
        let conn = log.conn.lock();
        let old_time = chrono::Utc::now() - chrono::Duration::days(100);
        let recent_time = chrono::Utc::now();
        for i in 1..=10 {
            conn.execute(
                "INSERT INTO audit_events(at, kind, session_id, message, extra) VALUES (?, ?, ?, ?, ?)",
                rusqlite::params![old_time.to_rfc3339(), "session_started", None::<String>, format!("old{}", i), "null"]
            ).unwrap();
        }
        for i in 1..=5 {
            conn.execute(
                "INSERT INTO audit_events(at, kind, session_id, message, extra) VALUES (?, ?, ?, ?, ?)",
                rusqlite::params![recent_time.to_rfc3339(), "session_started", None::<String>, format!("recent{}", i), "null"]
            ).unwrap();
        }
        let insert_count = 15;
        assert_eq!(insert_count, 15);
        let count_before: i64 = conn
            .prepare("SELECT COUNT(*) FROM audit_events")
            .unwrap()
            .query_row([], |row| row.get(0))
            .unwrap();
        assert_eq!(count_before, 15);
        drop(conn);
        let deleted = log.prune(90).unwrap();
        assert_eq!(deleted, 10);
        let count_after: i64 = log
            .conn
            .lock()
            .prepare("SELECT COUNT(*) FROM audit_events")
            .unwrap()
            .query_row([], |row| row.get(0))
            .unwrap();
        assert_eq!(count_after, 5);
        let conn = log.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT at, kind, session_id, message, extra FROM audit_events ORDER BY id ASC",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |row| {
                let at: String = row.get(0)?;
                let kind: String = row.get(1)?;
                let msg: String = row.get(3)?;
                Ok((at, kind, msg))
            })
            .unwrap();
        let mut raw_rows = Vec::new();
        for row in rows {
            raw_rows.push(row.unwrap());
        }
        drop(stmt);
        drop(conn);

        assert_eq!(raw_rows.len(), 5);
        let events = log.read_all_with_limit(20).unwrap();
        assert_eq!(events.len(), 5);
        for event in events {
            assert!(event.message.starts_with("recent"));
        }
    }

    mod history {
        use super::super::stats::{sessions, SessionOutcome};
        use super::super::*;
        use chrono::TimeZone;

        fn at(h: u32, m: u32) -> DateTime<Utc> {
            Utc.with_ymd_and_hms(2026, 12, 21, h, m, 0).unwrap()
        }

        fn e(
            kind: AuditKind,
            id: Uuid,
            msg: &str,
            when: DateTime<Utc>,
            extra: serde_json::Value,
        ) -> AuditEvent {
            AuditEvent { at: when, kind, session_id: Some(id), message: msg.into(), extra }
        }

        fn start(id: Uuid, when: DateTime<Utc>, mins: u64, hard: bool) -> AuditEvent {
            e(
                AuditKind::SessionStarted,
                id,
                "deep",
                when,
                serde_json::json!({ "duration_ms": mins * 60_000, "hard_mode": hard }),
            )
        }

        #[test]
        fn rebuilds_each_way_a_session_can_end() {
            let (a, b, c, d) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
            let events = vec![
                start(a, at(9, 0), 25, false),
                e(
                    AuditKind::SessionCompleted,
                    a,
                    "deep",
                    at(9, 25),
                    serde_json::json!({ "duration_ms": 25 * 60_000 }),
                ),
                start(b, at(10, 0), 30, false),
                e(
                    AuditKind::SessionStopped,
                    b,
                    "deep",
                    at(10, 10),
                    serde_json::json!({ "duration_ms": 30 * 60_000, "progressed_ms": 10 * 60_000 }),
                ),
                start(c, at(11, 0), 60, true),
                e(
                    AuditKind::SessionPanicked,
                    c,
                    "panic released",
                    at(11, 20),
                    serde_json::json!({ "profile": "deep" }),
                ),
                start(d, at(12, 0), 30, false),
                e(
                    AuditKind::SessionExtended,
                    d,
                    "deep",
                    at(12, 5),
                    serde_json::json!({ "duration_ms": 45 * 60_000 }),
                ),
            ];
            let out = sessions(&events, at(0, 0), at(23, 59), at(12, 40), Some(d));
            let got: Vec<_> = out
                .iter()
                .map(|r| (r.outcome, r.focused_ms / 60_000, r.planned_ms / 60_000))
                .collect();
            assert_eq!(
                got,
                vec![
                    (SessionOutcome::Completed, 25, 25),
                    (SessionOutcome::Stopped, 10, 30),
                    (SessionOutcome::Emergency, 20, 60),
                    (SessionOutcome::Running, 40, 45),
                ]
            );
            assert!(out[2].hard);
        }

        #[test]
        fn keeps_sessions_that_cross_the_window_edge_and_drops_the_rest() {
            let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
            let events = vec![
                start(a, at(8, 0), 120, false),
                e(
                    AuditKind::SessionCompleted,
                    a,
                    "deep",
                    at(10, 0),
                    serde_json::json!({ "duration_ms": 120 * 60_000 }),
                ),
                start(b, at(6, 0), 30, false),
                e(
                    AuditKind::SessionCompleted,
                    b,
                    "deep",
                    at(6, 30),
                    serde_json::json!({ "duration_ms": 30 * 60_000 }),
                ),
            ];
            let out = sessions(&events, at(9, 0), at(12, 0), at(13, 0), None);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].started_at, at(8, 0));
        }

        #[test]
        fn a_start_with_no_close_is_unknown_and_capped_at_its_plan() {
            let a = Uuid::new_v4();
            let out =
                sessions(&[start(a, at(9, 0), 25, false)], at(0, 0), at(23, 0), at(15, 0), None);
            assert_eq!(out[0].outcome, SessionOutcome::Unknown);
            assert_eq!(out[0].focused_ms, 25 * 60_000);
        }

        #[test]
        fn a_close_without_its_start_is_dropped() {
            let a = Uuid::new_v4();
            let events = vec![e(
                AuditKind::SessionCompleted,
                a,
                "deep",
                at(9, 0),
                serde_json::json!({ "duration_ms": 60_000 }),
            )];
            assert!(sessions(&events, at(0, 0), at(23, 0), at(15, 0), None).is_empty());
        }

        #[test]
        fn read_range_returns_only_the_window() {
            let dir = tempfile::tempdir().unwrap();
            let log = AuditLog::with_path(dir.path().join("a.sqlite3"));
            log.append(AuditKind::DaemonRestarted, None, "x");
            let now = Utc::now();
            let inside = log
                .read_range(now - chrono::Duration::minutes(1), now + chrono::Duration::minutes(1))
                .unwrap();
            assert_eq!(inside.len(), 1);
            let before = log
                .read_range(now - chrono::Duration::hours(2), now - chrono::Duration::hours(1))
                .unwrap();
            assert!(before.is_empty());
        }
    }
}
