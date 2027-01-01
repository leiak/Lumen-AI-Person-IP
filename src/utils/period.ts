/**
 * 前端算「最近 N 天」的周期文本。
 *
 * **口径与后端一致**（`src-tauri/src/domain/period.rs`）：
 * `起始日~结束日`，**含今天**，`N` 是天数不是「往回退几天」
 * （`recentPeriod(7)` 覆盖今天在内的 7 天，跨度 6 天）。
 *
 * **为什么前端也要有一份**：周期输入框要显示一个**默认的初值**（实算出来的周期文本），
 * 而后端算出来的周期只有发过去才知道——等它回来再显示，
 * 输入框会先空着再跳一下。
 *
 * **两边必须一致**：不一致的话，用户看到的默认值与后端实际算的会差一天。
 * **同一套算法，两处各写一遍**（Rust 一份、TS 一份）——
 * **改一处要记得改另一处**。
 */
export function recentPeriod(days: number): string {
  // **天数小于 1 一律按 1 天算**（后端 `recent_period` 的口径）：
  // 不然起始日晚于结束日，周期文本成了「倒着的一段」。
  const n = Math.max(1, Math.floor(days))
  const end = new Date()
  // **用 `setDate` 而不是减毫秒**：减毫秒是按「一天恒为 24 小时」算的，
  // 遇上**夏令时**（那一天有 23 小时或 25 小时）就会差一天；
  // `setDate` 走的是**日历算法**（`getDate()` 减 N 天，跨月自动进位，
  // 夏令时切换的那天也对）。
  const start = new Date(end.getTime())
  start.setDate(end.getDate() - (n - 1))
  return `${formatDate(start)}~${formatDate(end)}`
}

/**
 * 把一个 `Date` 格式成 `YYYY-MM-DD`（**本地时区**）。
 *
 * **不用 `toISOString`**：那是 UTC，跨时区会差一天——
 * 用户在东八区看到的「今天」会比后端算的「今天」早一天。
 */
function formatDate(d: Date): string {
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, '0')
  const day = String(d.getDate()).padStart(2, '0')
  return `${y}-${m}-${day}`
}
