/**
 * 按人设读的数据的**五档状态**（页面级）。
 *
 * **档位顺序一个字都不能改**：
 * 「还没有选中人设」→ 读取中（`loading`）→ 读取失败（`failed`）
 * → 正在读取…（`!loaded`）→ 空。
 * 顺序背后的理由写在 `src/stores/prompt.ts` 与
 * `src/stores/feedback.ts` 的 `loaded` 注释里——**别在这里另讲一套**。
 *
 * **为什么抽成文件**：设置页与看板页都要用这套档位，
 * 语义**必须完全一致**，手抄两份迟早漂（顺序或文案差一个字，
 * 界面就开始说错话）。
 *
 * **「还没有选中人设」是页面级的那一档**：有没有选中人设
 * store 不知道（人设的选中状态住在 `src/stores/ip.ts` 里），
 * 所以**由调用方把它传进来**。
 *
 * @param hasIp    有没有选中人设
 * @param loading  store 正在读
 * @param failed   上一次读失败
 * @param loaded   这个 store 问过了（成功、失败、被顶掉都算）
 * @param hasData  归属校验之后**有没有**数据
 * @param emptyText 没有数据那一档的文案
 */
export function ipScopedState(
  hasIp: boolean,
  loading: boolean,
  failed: boolean,
  loaded: boolean,
  hasData: boolean,
  emptyText: string,
): ScopedState {
  if (!hasIp) return { kind: 'text', text: '还没有选中人设' }
  if (loading) return { kind: 'text', text: '读取中' }
  if (failed) {
    return {
      kind: 'tag',
      text: '读取失败',
      type: 'warning',
      // **失败那一档要告诉用户怎么重试**：光挂一个标签，用户没法重试。
      // （**别把这一句塞进标签里**：标签会被撑成好长一串。）
      hint: '点页面右上角的「重新读取」重试',
    }
  }
  if (!loaded) return { kind: 'text', text: '正在读取…' }
  // **有数据就不说话**：最后一档是「还没有…」，
  // 有数据时说它就是**假话**。文本给空串，模板据此不渲染。
  if (hasData) return { kind: 'text', text: '' }
  return { kind: 'text', text: emptyText }
}

/** 状态档的形状。 */
export type ScopedState = {
  /** `tag` 渲染成标签，`text` 渲染成灰色小字。 */
  kind: 'tag' | 'text'
  /** 这一档的文案（空串 = 什么都不说）。 */
  text: string
  /** 标签的颜色（只有 `tag` 那一档用得上）。 */
  type?: 'warning'
  /** 标签旁边的小字（告诉用户怎么重试）。 */
  hint?: string
}
