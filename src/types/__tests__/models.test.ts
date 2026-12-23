import { describe, expect, it } from 'vitest'

import { SENTIMENT_LABELS, sentimentTagType } from '../models'

describe('评论标签映射', () => {
  it('四个情感倾向都有中文名', () => {
    expect(Object.keys(SENTIMENT_LABELS)).toEqual(['positive', 'neutral', 'negative', 'question'])
    // **中文名也要钉住**：手抄错一个字，界面上就会显示错，
    // 而键还在——只断言键名的话，抄错字是发现不了的。
    expect(SENTIMENT_LABELS).toEqual({
      positive: '正面',
      neutral: '中性',
      negative: '负面',
      question: '提问',
    })
  })

  it('负面用 error、提问用 info', () => {
    expect(sentimentTagType('negative')).toBe('error')
    expect(sentimentTagType('question')).toBe('info')
  })
})
