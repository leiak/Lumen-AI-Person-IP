-- 003_qc_options.sql
-- 给 ip_profile 加两列：质检的两个可配开关。
--
-- 1) ending_markers：结尾互动段的标志词。
--    留空 = 用默认那 6 个（见 domain/ending.rs 的 DEFAULT_MARKERS）；
--    填了 = **只用**用户填的这一份（替换，不是追加）。
--    为什么要有这列：默认标志词里有「欢迎」「留言」这类通用词，
--    文章结尾 120 字里出现一次就算「有互动段」，于是结构完整性误判成「完整」。
--    让用户自己定一份列表，误杀与漏报都由用户自己控制。
--
-- 2) banned_whole_word：禁用词是否按「整词」匹配（0 = 子串，1 = 整词）。
--    子串匹配会把「第一」匹配到「第一步」。中文没有空格，
--    真正的词边界得靠分词器（jieba-rs）切出来，
--    所以「整词」模式是拿分词结果去比对，不是拿子串去比对。
--    默认 0 = 保持既有行为，不给存量用户改语义。
--
-- 本次只加列，不加约束：SQLite 不支持 ALTER TABLE ... ADD CONSTRAINT，
-- 要加约束只能重建表，而 ip_profile 被 material/article 外键引用，重建牵动一大片。
ALTER TABLE ip_profile ADD COLUMN ending_markers TEXT;
ALTER TABLE ip_profile ADD COLUMN banned_whole_word INTEGER NOT NULL DEFAULT 0;
