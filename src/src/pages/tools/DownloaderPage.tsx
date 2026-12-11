/**
 * 下载管理页面
 * 移植自 src/routes/tools/downloader/+page.svelte
 */
import { useEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { ArrowLeft, Trash2, RefreshCw, Plus, Pause, Play, Folder, File } from 'lucide-react';
import Modal from '@/components/ui/Modal';
import { formatSize, formatSpeed, formatRelativeSec } from '@/lib/format';
import { useT } from '@/lib/i18n';
import './DownloaderPage.scss';

interface DownloadTask {
  id: string;
  url: string;
  filename: string;
  save_path: string;
  file_path: string;
  total_size: number;
  downloaded_size: number;
  status: string;
  error: string | null;
  created_at: number;
  started_at: number | null;
  completed_at: number | null;
  speed: number;
}

interface ProgressEvent {
  id: string;
  downloaded: number;
  total: number;
  speed: number;
  progress: number;
}

// 最终下载事件（下载结束：完成/失败，含时间戳）
interface FinalEvent {
  id: string;
  status: string;
  filename: string;
  file_path: string;
  finished_at: number | null;
  total: number;
  error: string | null;
}

interface FinalNotice {
  type: 'success' | 'error';
  message: string;
}

function getStatusInfo(status: string): { text: string; className: string } {
  switch (status) {
    case 'Pending':
      return { text: 'tools.downloader.status-pending', className: 's-pending' };
    case 'Downloading':
      return { text: 'tools.downloader.status-downloading', className: 's-downloading' };
    case 'Paused':
      return { text: 'tools.downloader.status-paused', className: 's-paused' };
    case 'Completed':
      return { text: 'tools.downloader.status-completed', className: 's-completed' };
    case 'Failed':
      return { text: 'tools.downloader.status-failed', className: 's-failed' };
    case 'Cancelled':
      return { text: 'tools.downloader.status-cancelled', className: 's-cancelled' };
    default:
      return { text: status, className: '' };
  }
}

export default function DownloaderPage() {
  const t = useT();
  const navigate = useNavigate();

  const [tasks, setTasks] = useState<DownloadTask[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');

  // 新建下载弹窗
  const [showAddModal, setShowAddModal] = useState(false);
  const [newUrl, setNewUrl] = useState('');
  const [newFilename, setNewFilename] = useState('');
  const [newPath, setNewPath] = useState('');
  const [formError, setFormError] = useState('');
  const [formSaving, setFormSaving] = useState(false);

  // 进度跟踪
  const [progressMap, setProgressMap] = useState<Record<string, ProgressEvent>>({});

  // 最终下载事件提示（完成/失败，带时间）
  const [finalNotice, setFinalNotice] = useState<FinalNotice | null>(null);
  const noticeTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const [confirmClear, setConfirmClear] = useState(false);

  function showFinalNotice(type: 'success' | 'error', message: string) {
    setFinalNotice({ type, message });
    if (noticeTimer.current) clearTimeout(noticeTimer.current);
    noticeTimer.current = setTimeout(() => setFinalNotice(null), 5000);
  }

  async function loadTasks() {
    setLoading(true);
    setError('');
    try {
      setTasks(await invoke<DownloadTask[]>('list_downloads'));
    } catch (e) {
      setError(t('tools.downloader.failed-to-load-error', { error: String(e) }));
    } finally {
      setLoading(false);
    }
  }

  function getProgress(taskId: string): ProgressEvent | undefined {
    return progressMap[taskId];
  }

  // ===== 初始化 + 事件监听 =====
  useEffect(() => {
    const unlistens: UnlistenFn[] = [];

    (async () => {
      await loadTasks();

      // 监听下载进度
      unlistens.push(
        await listen<ProgressEvent>('download-progress', (event) => {
          setProgressMap((prev) => ({ ...prev, [event.payload.id]: event.payload }));
        })
      );

      // 监听下载完成
      unlistens.push(
        await listen<{ id: string }>('download-complete', () => {
          loadTasks();
        })
      );

      // 监听最终下载事件（完成/失败，含时间戳）
      unlistens.push(
        await listen<FinalEvent>('download-final', (event) => {
          const p = event.payload;
          const time = p.finished_at ? formatRelativeSec(p.finished_at) : '';
          if (p.status === 'Completed') {
            showFinalNotice('success', t('tools.downloader.download-complete-name-time', { name: p.filename, time }));
          } else if (p.status === 'Failed') {
            showFinalNotice(
              'error',
              p.error
                ? t('tools.downloader.download-failed-name-time-error', {
                    name: p.filename,
                    time,
                    error: p.error,
                  })
                : t('tools.downloader.download-failed-name-time', { name: p.filename, time })
            );
          }
          loadTasks();
        })
      );
    })();

    return () => {
      for (const u of unlistens) u();
      if (noticeTimer.current) clearTimeout(noticeTimer.current);
    };
  }, []);

  // ===== 新增下载 =====
  function openAddModal() {
    setNewUrl('');
    setNewFilename('');
    setNewPath('');
    setFormError('');
    setFormSaving(false);
    setShowAddModal(true);
  }

  async function addDownload() {
    setFormError('');
    if (!newUrl.trim()) {
      setFormError(t('tools.downloader.enter-a-download-url'));
      return;
    }

    setFormSaving(true);
    try {
      await invoke('add_download', {
        url: newUrl.trim(),
        filename: newFilename.trim() || null,
        savePath: newPath.trim() || null,
      });
      setShowAddModal(false);
      await loadTasks();
    } catch (e) {
      setFormError(t('tools.downloader.failed-to-add-error', { error: String(e) }));
    } finally {
      setFormSaving(false);
    }
  }

  // ===== 操作 =====
  async function pauseTask(taskId: string) {
    try {
      await invoke('pause_download', { taskId });
      await loadTasks();
    } catch (e) {
      setError(t('tools.downloader.failed-to-pause-error', { error: String(e) }));
    }
  }

  async function resumeTask(taskId: string) {
    try {
      await invoke('start_download', { taskId });
      await loadTasks();
    } catch (e) {
      setError(t('tools.downloader.failed-to-resume-error', { error: String(e) }));
    }
  }

  async function retryTask(taskId: string) {
    try {
      await invoke('retry_download', { taskId });
      await loadTasks();
    } catch (e) {
      setError(t('tools.downloader.failed-to-retry-error', { error: String(e) }));
    }
  }

  async function deleteTask(taskId: string, deleteFile = false) {
    try {
      await invoke('delete_download', { taskId, deleteFile });
      setProgressMap((prev) => {
        const next = { ...prev };
        delete next[taskId];
        return next;
      });
      await loadTasks();
    } catch (e) {
      setError(t('tools.downloader.delete-failed-error', { error: String(e) }));
    }
  }

  async function openFolder(path: string) {
    try {
      await invoke('open_download_folder', { path });
    } catch (e) {
      setError(t('tools.downloader.failed-to-open-folder-error', { error: String(e) }));
    }
  }

  async function openFile(path: string) {
    try {
      await invoke('open_download_file', { path });
    } catch (e) {
      setError(t('tools.downloader.failed-to-open-file-error', { error: String(e) }));
    }
  }

  // 清空记录（二次确认，防止误操作）
  async function clearHistory() {
    if (!confirmClear) {
      setConfirmClear(true);
      return;
    }
    setConfirmClear(false);
    try {
      await invoke('clear_download_history');
      setProgressMap({});
      await loadTasks();
    } catch (e) {
      setError(t('tools.downloader.failed-to-clear-error', { error: String(e) }));
    }
  }

  function getProgressBar(task: DownloadTask): number {
    const progress = getProgress(task.id);
    if (progress) return progress.progress;
    if (task.total_size > 0) return Math.round((task.downloaded_size / task.total_size) * 100);
    return 0;
  }

  return (
    <div className="downloader-page">
      {/* 页头 */}
      <div className="page-header">
        <div className="header-left">
          <button className="btn-back" onClick={() => navigate('/tools')}>
            <ArrowLeft size={18} strokeWidth={2.5} />
            {t('tools.downloader.back')}
          </button>
          <h1>{t('tools.downloader.downloads')}</h1>
        </div>
        <div className="header-actions">
          <button
            className={`btn-clear${confirmClear ? ' confirming' : ''}`}
            onClick={clearHistory}
          >
            <Trash2 size={16} strokeWidth={2.5} />
            {confirmClear ? t('tools.downloader.clear-all') : t('tools.downloader.clear-history')}
          </button>
          <button className="btn-refresh" onClick={loadTasks} disabled={loading}>
            <RefreshCw size={16} strokeWidth={2.5} />
            {t('tools.downloader.refresh')}
          </button>
          <button className="btn-add" onClick={openAddModal}>
            <Plus size={16} strokeWidth={2.5} />
            {t('tools.downloader.new-download')}
          </button>
        </div>
      </div>

      {error && (
        <div className="error-banner">
          <span>⚠️</span>
          <span>{error}</span>
          <button className="error-dismiss" onClick={() => setError('')}>
            ✕
          </button>
        </div>
      )}

      {/* 最终下载事件提示（完成/失败，带时间） */}
      {finalNotice && (
        <div className={`final-notice ${finalNotice.type}`}>
          <span>{finalNotice.type === 'success' ? '✅' : '⚠️'}</span>
          <span>{finalNotice.message}</span>
          <button className="error-dismiss" onClick={() => setFinalNotice(null)}>
            ✕
          </button>
        </div>
      )}

      {/* 加载 */}
      {loading && (
        <div className="loading">
          <div className="spinner" />
          <span>{t('tools.downloader.loading')}</span>
        </div>
      )}

      {/* 空状态 */}
      {!loading && tasks.length === 0 && !error && (
        <div className="empty-state">
          <div className="empty-icon-big">📥</div>
          <h3>{t('tools.downloader.no-downloads-yet')}</h3>
          <p>{t('tools.downloader.click-new-download-to-start-your-first-o')}</p>
        </div>
      )}

      {/* 下载列表 */}
      {!loading && tasks.length > 0 && (
        <>
          <div className="tasks-count">{t('tools.downloader.n-tasks', { n: tasks.length })}</div>
          <div className="tasks-list">
            {tasks.map((task) => {
              const statusInfo = getStatusInfo(task.status);
              const progressValue = getProgressBar(task);
              const prog = getProgress(task.id);
              return (
                <div key={task.id} className="task-card">
                  <div className="task-main">
                    <div className="task-info">
                      <div className="task-header-row">
                        <h3 className="task-filename">{task.filename}</h3>
                        <span className={`task-status ${statusInfo.className}`}>
                          {t(statusInfo.text)}
                        </span>
                      </div>
                      <div className="task-url" title={task.url}>
                        {task.url}
                      </div>
                      <div className="task-meta">
                        {task.status === 'Downloading' && prog ? (
                          <>
                            <span className="meta-speed">{formatSpeed(prog.speed)}</span>
                            <span className="meta-divider">·</span>
                            <span className="meta-size">
                              {formatSize(prog.downloaded)} / {formatSize(prog.total)}
                            </span>
                          </>
                        ) : task.total_size > 0 ? (
                          <span className="meta-size">
                            {formatSize(task.downloaded_size)} / {formatSize(task.total_size)}
                          </span>
                        ) : task.status === 'Downloading' ? (
                          <span className="meta-size">{formatSize(task.downloaded_size)}</span>
                        ) : null}
                        <span className="meta-divider">·</span>
                        <span className="meta-time">{formatRelativeSec(task.created_at)}</span>
                        {task.status === 'Completed' && task.completed_at && (
                          <>
                            <span className="meta-divider">·</span>
                            <span className="meta-time">
                              {t('tools.downloader.finished-time', {
                                time: formatRelativeSec(task.completed_at),
                              })}
                            </span>
                          </>
                        )}
                      </div>
                    </div>

                    {/* 进度条 */}
                    {(task.status === 'Downloading' ||
                      task.status === 'Paused' ||
                      task.status === 'Pending') && (
                      <div className="progress-bar-wrapper">
                        <div className="progress-bar">
                          <div
                            className={`progress-fill${task.status === 'Paused' ? ' paused' : ''}`}
                            style={{ width: `${progressValue}%` }}
                          />
                        </div>
                        <span className="progress-text">{progressValue}%</span>
                      </div>
                    )}

                    {/* 错误信息 */}
                    {task.error && (
                      <div className="task-error">
                        <span>⚠️</span>
                        <span>{task.error}</span>
                      </div>
                    )}
                  </div>

                  <div className="task-actions">
                    {/* 下载中 → 暂停 */}
                    {task.status === 'Downloading' && (
                      <button
                        className="btn-action btn-pause"
                        onClick={() => pauseTask(task.id)}
                        title={t('tools.downloader.pause')}
                      >
                        <Pause size={14} strokeWidth={2.5} />
                        {t('tools.downloader.pause')}
                      </button>
                    )}

                    {/* 暂停 → 继续 */}
                    {task.status === 'Paused' && (
                      <button
                        className="btn-action btn-resume"
                        onClick={() => resumeTask(task.id)}
                        title={t('tools.downloader.continue')}
                      >
                        <Play size={14} strokeWidth={2.5} />
                        {t('tools.downloader.continue')}
                      </button>
                    )}

                    {/* 失败/取消 → 重试 */}
                    {(task.status === 'Failed' || task.status === 'Cancelled') && (
                      <button
                        className="btn-action btn-retry"
                        onClick={() => retryTask(task.id)}
                        title={t('tools.downloader.retry')}
                      >
                        <RefreshCw size={14} strokeWidth={2.5} />
                        {t('tools.downloader.retry')}
                      </button>
                    )}

                    {/* 已完成 → 打开文件/文件夹 */}
                    {task.status === 'Completed' && (
                      <>
                        <button
                          className="btn-action btn-file"
                          onClick={() => openFile(task.file_path)}
                          title={t('tools.downloader.open-file')}
                        >
                          <File size={14} strokeWidth={2.5} />
                          {t('tools.downloader.open-file')}
                        </button>
                        <button
                          className="btn-action btn-folder"
                          onClick={() => openFolder(task.save_path)}
                          title={t('tools.downloader.open-folder')}
                        >
                          <Folder size={14} strokeWidth={2.5} />
                        </button>
                      </>
                    )}

                    {/* 删除（带确认） */}
                    <div className="btn-group">
                      <button
                        className="btn-action btn-delete-sm"
                        onClick={() => deleteTask(task.id, false)}
                        title={t('tools.downloader.delete-task')}
                      >
                        <Trash2 size={14} strokeWidth={2.5} />
                      </button>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </>
      )}

      {/* 新建下载弹窗 */}
      <Modal
        open={showAddModal}
        onClose={() => setShowAddModal(false)}
        title={t('tools.downloader.new-download')}
        closeOnOverlay={false}
        footer={
          <button className="btn-save" onClick={addDownload} disabled={formSaving}>
            {formSaving ? t('tools.downloader.adding') : t('tools.downloader.start-download')}
          </button>
        }
      >
        {formError && <div className="form-error">{formError}</div>}
        <div className="form-group">
          <label>
            {t('tools.downloader.download-url')} <span className="required">*</span>
          </label>
          <input
            type="text"
            value={newUrl}
            onChange={(e) => setNewUrl(e.target.value)}
            placeholder="https://example.com/file.zip"
          />
        </div>
        <div className="form-group">
          <label>
            {t('tools.downloader.filename')} <span className="optional-tag">{t('tools.downloader.optional')}</span>
          </label>
          <input
            type="text"
            value={newFilename}
            onChange={(e) => setNewFilename(e.target.value)}
            placeholder={t('tools.downloader.leave-empty-to-extract-from-the-url')}
          />
        </div>
        <div className="form-group">
          <label>
            {t('tools.downloader.save-path')} <span className="optional-tag">{t('tools.downloader.optional')}</span>
          </label>
          <input
            type="text"
            value={newPath}
            onChange={(e) => setNewPath(e.target.value)}
            placeholder={t('tools.downloader.leave-empty-to-use-the-system-downloads')}
          />
        </div>
      </Modal>
    </div>
  );
}
