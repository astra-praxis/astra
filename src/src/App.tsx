import { HashRouter, Routes, Route, Navigate } from 'react-router';
import AppLayout from './components/layout/AppLayout';
import SettingsPage from './pages/settings/SettingsPage';

export default function App() {
  return (
    <HashRouter>
      <Routes>
        <Route element={<AppLayout />}>
          <Route path="/" element={<Navigate to="/agent" replace />} />
          {/* Agent 页是唯一常驻底页（由 AppLayout 直接渲染）；设置走弹框叠加 */}
          <Route path="/agent" element={null} />
          {/* 设置中心：六类分类；模型主从视图、工作空间切换器都在这里/顶栏 */}
          <Route path="/settings" element={<Navigate to="/settings/general" replace />} />
          <Route path="/settings/:section" element={<SettingsPage />} />
          <Route path="*" element={<Navigate to="/agent" replace />} />
        </Route>
      </Routes>
    </HashRouter>
  );
}
