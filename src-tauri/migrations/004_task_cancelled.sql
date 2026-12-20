-- 004_task_cancelled.sql
-- 给 task_run 的 status 加一个 'cancelled'。
--
-- 为什么现在才加：用户主动取消的任务原来被写成 failed，
-- 在任务中心显示成红色「失败」——用户明明是自己点的取消，
-- 看到的却是「失败」。终审 P1-9 把它挂到 S5。
--
-- 为什么必须重建表：SQLite 不能 ALTER 一个 CHECK 约束，
-- 只能把表建一遍、把数据搬过去、把旧表删掉。
--
-- 为什么重建是安全的：**没有任何表外键引用 task_run**
-- （它是一张没人指向的日志表），所以 DROP 旧表不牵动任何别的表。
--
-- 注意：不要写 BEGIN / COMMIT —— 迁移执行器（infra/db.rs:107）
-- 已经把每个迁移文件包在一把 IMMEDIATE 事务里了，
-- 自己再开事务会撞「不能在事务里开事务」。
CREATE TABLE task_run_new (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  job        TEXT NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('queued','running','success','failed','cancelled')),
  message    TEXT,
  attempt    INTEGER DEFAULT 0,
  started_at TEXT DEFAULT (datetime('now','localtime')),
  ended_at   TEXT
);
INSERT INTO task_run_new (id, job, status, message, attempt, started_at, ended_at)
  SELECT id, job, status, message, attempt, started_at, ended_at FROM task_run;
DROP TABLE task_run;
ALTER TABLE task_run_new RENAME TO task_run;
CREATE INDEX idx_taskrun_started ON task_run(started_at DESC);
