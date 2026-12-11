import { useNavigate } from 'react-router';
import { Pencil, Play, Square, Trash2 } from 'lucide-react';
import type { ModelConfig } from './types';
import { useT } from '@/lib/i18n';
import './ModelCard.scss';

interface ModelCardProps {
  model: ModelConfig;
  isRunning: boolean;
  /** 运行中的实例是否由 astra 之外启动（外部实例无法在应用内停止） */
  external?: boolean;
  isLoading: boolean;
  onDelete: (model: ModelConfig) => void;
  onStop: (model: ModelConfig) => void;
  onStart: (model: ModelConfig) => void;
  onEdit: (model: ModelConfig) => void;
}

export default function ModelCard({
  model,
  isRunning,
  external = false,
  isLoading,
  onDelete,
  onStop,
  onStart,
  onEdit,
}: ModelCardProps) {
  const t = useT();
  const navigate = useNavigate();

  return (
    <div className="model-card">
      <div className="model-card__header">
        <span className="model-card__icon">🧩</span>
        <div className="model-card__info">
          <h3 className="model-card__name">{model.name}</h3>
          <div className="model-card__meta">
            <span className="model-card__meta-tag">{t('models.card.port-port', { port: model.port })}</span>
            <span className="model-card__meta-tag">ngl {model.ngl}</span>
          </div>
        </div>
        <span
          className={`model-card__status ${
            isRunning ? 'model-card__status--running' : 'model-card__status--stopped'
          }`}
        >
          {isRunning ? (external ? t('models.card.running-externally') : t('models.card.running')) : t('models.card.stopped')}
        </span>
      </div>

      <div className="model-card__paths">
        <div className="model-card__path-row">
          <span className="model-card__path-label">{t('models.card.model')}</span>
          <span className="model-card__path-value" title={model.model_path}>
            {model.model_path}
          </span>
        </div>
      </div>

      <div className="model-card__footer">
        <div className="model-card__footer-left">
          <button
            className="model-card__btn-delete"
            onClick={() => onDelete(model)}
            title={t('models.card.delete')}
          >
            <Trash2 size={14} strokeWidth={1.8} />
          </button>
          {isLoading && (
            <span className="model-card__action-loading">
              <span className="mini-spinner" />
              {t('models.card.working')}
            </span>
          )}
        </div>
        <div className="model-card__actions">
          {isRunning ? (
            external ? (
              <span
                className="model-card__external"
                title={t('models.card.this-server-runs-outside-astra-terminal')}
              >
                {t('models.card.external')}
              </span>
            ) : (
              <button
                className="model-card__btn-stop"
                onClick={() => onStop(model)}
                disabled={isLoading}
              >
                <Square size={14} strokeWidth={1.8} />
                {t('models.card.stop')}
              </button>
            )
          ) : (
            <button
              className="model-card__btn-start"
              onClick={() => onStart(model)}
              disabled={isLoading}
            >
              <Play size={14} strokeWidth={1.8} />
              {t('models.card.start')}
            </button>
          )}
          <button
            className="model-card__btn-detail"
            onClick={() => navigate(`/models/${model.id}`)}
          >
            {t('models.card.details')}
          </button>
          <button className="model-card__btn-edit" onClick={() => onEdit(model)} title={t('models.card.edit')}>
            <Pencil size={14} strokeWidth={1.8} />
          </button>
        </div>
      </div>
    </div>
  );
}
