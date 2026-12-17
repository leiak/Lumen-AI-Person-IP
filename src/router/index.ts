import { createRouter, createWebHashHistory } from 'vue-router'

/**
 * 必须用 hash history：Tauri 打包后以 file:// 协议加载页面，
 * history 模式在生产包中无法匹配路由。
 */
const router = createRouter({
  history: createWebHashHistory(),
  routes: [
    { path: '/', redirect: '/ip' },
    { path: '/ip', name: 'ip', component: () => import('../pages/IpProfile.vue'), meta: { title: '人设配置' } },
    { path: '/materials', name: 'materials', component: () => import('../pages/Materials.vue'), meta: { title: '素材库' } },
    { path: '/studio', name: 'studio', component: () => import('../pages/Studio.vue'), meta: { title: '创作台' } },
    { path: '/tasks', name: 'tasks', component: () => import('../pages/Tasks.vue'), meta: { title: '任务中心' } },
    { path: '/publish', name: 'publish', component: () => import('../pages/Publish.vue'), meta: { title: '发布管理' } },
    { path: '/dashboard', name: 'dashboard', component: () => import('../pages/Dashboard.vue'), meta: { title: '数据看板' } },
    { path: '/settings', name: 'settings', component: () => import('../pages/Settings.vue'), meta: { title: '设置' } },
    // 兜底：未知 hash 重定向到人设页，不渲染只有侧边栏的空壳。
    { path: '/:pathMatch(.*)*', redirect: '/ip' },
  ],
})

export default router
