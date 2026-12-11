import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import Modal from '@/components/ui/Modal';
import type { ProjectCard } from './types';
import { SquarePen } from 'lucide-react';
import { useT } from '@/lib/i18n';
import './CreateProjectModal.scss';

interface Props {
  workspacePath: string;
  onClose: () => void;
  onCreated: (project: ProjectCard) => void;
  onError: (message: string) => void;
}

export default function CreateProjectModal({
  workspacePath,
  onClose,
  onCreated,
  onError,
}: Props) {
  const t = useT();
  const [newFolderName, setNewFolderName] = useState('');
  const [newProjectName, setNewProjectName] = useState('');
  const [creating, setCreating] = useState(false);

  function requestClose() {
    if (creating) return;
    onClose();
  }

  async function createNewProject() {
    const folder = newFolderName.trim();
    if (!folder) return;
    setCreating(true);
    try {
      const newProject = await invoke<ProjectCard>('create_project', {
        workspacePath,
        folderName: folder,
        projectName: newProjectName.trim(),
      });
      onCreated(newProject);
    } catch (e) {
      onError(t('home.create.failed-to-create-error', { error: String(e) }));
    } finally {
      setCreating(false);
    }
  }

  return (
    <Modal
      open
      title={t('home.create.new-project')}
      onClose={requestClose}
      closeDisabled={creating}
      closeOnOverlay={false}
      footer={
        <button
          className="create-project-modal__confirm-btn"
          onClick={createNewProject}
          disabled={!newFolderName.trim() || !newProjectName.trim() || creating}
        >
          {creating ? (
            <>
              <span className="create-project-modal__btn-spinner" />
              {t('home.create.creating')}
            </>
          ) : (
            <>
              <SquarePen size={16} strokeWidth={2.5} />
              {t('home.create.create-project')}
            </>
          )}
        </button>
      }
    >
      <div className="form-group">
        <label htmlFor="folder-name">
          {t('home.create.folder-name')} <span className="required">*</span>
        </label>
        <input
          id="folder-name"
          type="text"
          placeholder={t('home.create.e-g-my-project')}
          value={newFolderName}
          onChange={(e) => setNewFolderName(e.target.value)}
          disabled={creating}
          onKeyDown={(e) => e.key === 'Enter' && createNewProject()}
        />
        <p className="input-hint">{t('home.create.creates-a-subfolder-with-this-name-in-th')}</p>
      </div>
      <div className="form-group">
        <label htmlFor="project-name">
          {t('home.create.project-name')} <span className="required">*</span>
        </label>
        <input
          id="project-name"
          type="text"
          placeholder={t('home.create.enter-a-display-name-for-the-project')}
          value={newProjectName}
          onChange={(e) => setNewProjectName(e.target.value)}
          disabled={creating}
          onKeyDown={(e) => e.key === 'Enter' && createNewProject()}
        />
        <p className="input-hint">{t('home.create.title-of-the-project-s-readme-md')}</p>
      </div>
    </Modal>
  );
}
