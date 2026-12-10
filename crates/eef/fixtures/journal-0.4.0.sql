-- Journal schema written by the released eef 0.4.0 coordinator (eef.exe from the
-- v0.4.0 eef-installer) on a fresh database, dumped with Python's sqlite3 iterdump.
-- Used to test that node trust upgrades a real 0.4.0 journal additively.
BEGIN TRANSACTION;
CREATE TABLE automation_authorizations (authorization_id TEXT PRIMARY KEY, record_json TEXT NOT NULL, reserved_bytes INTEGER NOT NULL);
CREATE TABLE automation_definitions (definition_id TEXT PRIMARY KEY, record_json TEXT NOT NULL);
CREATE TABLE automation_occurrence_archives (archive_id TEXT PRIMARY KEY, reservation_id TEXT UNIQUE NOT NULL, job_id TEXT UNIQUE NOT NULL, record_json TEXT NOT NULL);
CREATE TABLE automation_occurrences (reservation_id TEXT PRIMARY KEY, job_id TEXT UNIQUE NOT NULL, record_json TEXT NOT NULL);
CREATE TABLE automation_schedules(schedule_id TEXT PRIMARY KEY,record_json TEXT NOT NULL,reserved_bytes INTEGER NOT NULL);
CREATE TABLE automation_triggers(trigger_id TEXT PRIMARY KEY,schedule_id TEXT NOT NULL,ordinal INTEGER NOT NULL,request_id TEXT UNIQUE NOT NULL,reservation_id TEXT UNIQUE NOT NULL,record_json TEXT NOT NULL,UNIQUE(schedule_id,ordinal));
CREATE TABLE conversation (
                id INTEGER PRIMARY KEY AUTOINCREMENT, ts REAL NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL
            , request_context TEXT);
CREATE TABLE durable_jobs (job_id TEXT PRIMARY KEY, plan_json TEXT NOT NULL, updated_ms INTEGER NOT NULL, reserved_bytes INTEGER NOT NULL DEFAULT 0);
CREATE TABLE facts (
                id INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT NOT NULL UNIQUE,
                value_json TEXT NOT NULL, confidence REAL NOT NULL DEFAULT 0.5,
                source TEXT NOT NULL DEFAULT 'user', created_at REAL NOT NULL, updated_at REAL NOT NULL
            );
CREATE TABLE interpreter_allowance_accounts (
        policy_id TEXT PRIMARY KEY, record_json TEXT NOT NULL CHECK(length(CAST(record_json AS BLOB))<=4096));
CREATE TABLE interpreter_allowance_attempts (
        grant_id TEXT PRIMARY KEY,policy_id TEXT NOT NULL,sequence INTEGER NOT NULL CHECK(sequence>0),
        source_job_id TEXT NOT NULL,source_revision INTEGER NOT NULL CHECK(source_revision>0),
        stage TEXT NOT NULL CHECK(stage IN ('initial','clarification','method')),
        operation_id TEXT NOT NULL,origin_node TEXT NOT NULL,provider_node TEXT NOT NULL,
        record_json TEXT NOT NULL CHECK(length(CAST(record_json AS BLOB))<=2097152),
        reserved_bytes INTEGER NOT NULL CHECK(reserved_bytes>=0 AND reserved_bytes<=2097152),
        UNIQUE(policy_id,sequence),UNIQUE(source_job_id,source_revision,stage),UNIQUE(origin_node,operation_id,stage));
CREATE TABLE interpreter_service_policies (
        policy_id TEXT PRIMARY KEY,generation INTEGER NOT NULL UNIQUE CHECK(generation>0),
        record_json TEXT NOT NULL CHECK(length(CAST(record_json AS BLOB))<=16384),
        reserved_bytes INTEGER NOT NULL CHECK(reserved_bytes IN (0,1024)),
        revocation_receipt TEXT UNIQUE,
        CHECK((revocation_receipt IS NULL AND reserved_bytes=1024) OR (revocation_receipt IS NOT NULL AND reserved_bytes=0)));
CREATE TABLE model_verification_intents (source_id TEXT PRIMARY KEY, record_json TEXT NOT NULL CHECK(length(CAST(record_json AS BLOB))<=4096));
CREATE TABLE notes (
                id INTEGER PRIMARY KEY AUTOINCREMENT, note TEXT NOT NULL, created_at REAL NOT NULL
            );
CREATE TABLE setup_model_checks (check_id TEXT PRIMARY KEY,record_json TEXT NOT NULL CHECK(length(CAST(record_json AS BLOB))<=4096),reserved_bytes INTEGER NOT NULL CHECK(reserved_bytes=4096));
DELETE FROM "sqlite_sequence";
COMMIT;
