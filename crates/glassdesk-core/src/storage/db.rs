//! SQLite WAL database connection, pragmas, schema migrations, and default seeding.

use std::fs;
use std::path::Path;

use chrono::Utc;
use rusqlite::Connection;
use uuid::Uuid;

use crate::DomainError;
use crate::models::{GlassThemeConfig, WorkspaceProfile};
use crate::storage::repo;

/// Current SQLite schema version tracked via `PRAGMA user_version`.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Initial ERD v2.1 DDL migration script embedded at compile time.
const MIGRATION_001_INITIAL: &str = include_str!("../../migrations/001_initial_schema.sql");

/// SQLite WAL-backed persistence handle for GlassDesk.
#[derive(Debug)]
pub struct Database {
    conn: Connection,
}

impl Database {
    /// Opens (or creates) a file-backed SQLite database at `path`, applies WAL/durability
    /// pragmas, and runs any pending schema migrations.
    ///
    /// Parent directories are created automatically if they do not exist.
    ///
    /// # Errors
    /// Returns [`DomainError::Io`] if parent directories cannot be created, or
    /// [`DomainError::Storage`] if opening, configuring, or migrating SQLite fails.
    pub fn open(path: &Path) -> Result<Self, DomainError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.configure_pragmas()?;
        db.run_migrations()?;
        Ok(db)
    }

    /// Opens an ephemeral in-memory SQLite database with full pragmas and schema migrations applied.
    ///
    /// Intended for fast unit and integration tests.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] if opening or migrating the in-memory database fails.
    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.configure_pragmas()?;
        db.run_migrations()?;
        Ok(db)
    }

    /// Returns the underlying SQLite connection reference for internal storage helpers.
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Queries the active SQLite `PRAGMA journal_mode`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] if the pragma query fails.
    pub fn journal_mode(&self) -> Result<String, DomainError> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        Ok(mode)
    }

    /// Queries the current SQLite `PRAGMA user_version`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] if the pragma query fails.
    pub fn schema_version(&self) -> Result<u32, DomainError> {
        let version: u32 = self
            .conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))?;
        Ok(version)
    }

    /// Seeds the default Liquid Glass theme and an active `"Default"` [`WorkspaceProfile`]
    /// if the database currently contains no profiles.
    ///
    /// If one or more profiles already exist, returns the active profile (or the first profile
    /// if none is marked active) without modifying existing data.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] or [`DomainError::Validation`] if seeding or querying fails.
    pub fn seed_default_if_empty(&self) -> Result<WorkspaceProfile, DomainError> {
        if let Some(active) = self.get_active_profile()? {
            return Ok(active);
        }

        let existing = self.list_profiles()?;
        if let Some(first) = existing.into_iter().next() {
            return Ok(first);
        }

        let tx = self.conn.unchecked_transaction()?;
        let theme = GlassThemeConfig::default_liquid_glass();
        repo::upsert_theme_conn(&tx, &theme)?;

        let now = Utc::now();
        let profile = WorkspaceProfile {
            profile_id: Uuid::new_v4(),
            name: "Default".to_string(),
            is_active: true,
            is_layout_locked: false,
            default_theme_id: theme.theme_id,
            created_at: now,
            updated_at: now,
        };
        repo::upsert_profile_conn(&tx, &profile)?;
        tx.commit()?;

        Ok(profile)
    }

    fn configure_pragmas(&self) -> Result<(), DomainError> {
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 3000;",
        )?;
        Ok(())
    }

    fn run_migrations(&self) -> Result<(), DomainError> {
        let version = self.schema_version()?;
        if version > CURRENT_SCHEMA_VERSION {
            return Err(DomainError::Storage(format!(
                "database schema version {version} is newer than supported version {CURRENT_SCHEMA_VERSION}"
            )));
        }

        if version < 1 {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(MIGRATION_001_INITIAL)?;
            tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
            tx.commit()?;
        }

        Ok(())
    }
}
