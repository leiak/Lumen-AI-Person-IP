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
-- **老数据不回填**：老库里「用户主动取消」的任务**仍然是 `failed`**
-- （取消路径写的是 `status = 'failed', message = '生成已取消'`），
-- 迁移之后它们在任务中心**仍然显示「失败」**——
-- 也就是说这个特性**对存量用户暂时不生效**。
--
-- **为什么选择不回填**：回填要靠 `message` 的**中文文案**去认
-- （「生成已取消」）——**文案一改规则就失效**，而且失效是**静默**的
-- （没有测试会发现「回填规则与文案对不上」）；
-- 而存量数据量很小，用户自己看一眼任务中心就够了。
-- 换句话说：**宁可让存量数据保持原样，也不要用一条靠文案匹配的
-- 启发式规则去改写用户的历史数据**。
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
-- `DROP TABLE` 会**连带删掉旧索引**，所以这里必须重建它
-- （名字与定义与 `001_init.sql` 里那份一致，否则索引会静默消失）。
CREATE INDEX idx_taskrun_started ON task_run(started_at DESC);

-- **迁移之后 `sqlite_sequence` 的自增高水位会降到「现存最大 id」**：
-- `DROP TABLE task_run` 删掉了旧行（连同它在 `sqlite_sequence` 里的记录），
-- `ALTER TABLE task_run_new RENAME TO task_run` 又把 `sqlite_sequence` 里
-- 那条**表名**同步改掉（`'task_run_new'` → `'task_run'`），
-- 新表的自增高水位由搬过去的**最大 id** 决定。
--
-- **今天没有实际影响**：还没有「清理旧任务行」的功能，
-- 所以最大 id 就是历史最大值，高水位不会倒退。
-- **将来若加了清理功能**：被删掉的 id 会在迁移后被**复用**
-- （没有外键指向 `task_run`，所以影响有限——但要知道这件事）。

