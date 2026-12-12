import { lazy, Suspense, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { artifactExtension, type GenerationFileAsset } from './api';
import type { GenerationImageScope } from '../api/types';

export type ModelSource = { scope: GenerationImageScope; asset: GenerationFileAsset; label: string };
const Studio = lazy(() => import('./ModelStudio'));
export function ModelPreview({
  scope,
  asset,
  models = [],
}: {
  scope: GenerationImageScope;
  asset: GenerationFileAsset;
  models?: ModelSource[];
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [wide, setWide] = useState(false);
  const [open, setOpen] = useState(false);
  if (artifactExtension(asset) !== 'glb') return null;
  const choices = [
    ...new Map(
      models
        .filter((m) => artifactExtension(m.asset) === 'glb' && m.asset.id !== asset.id)
        .map((m) => [m.asset.id, m]),
    ).values(),
  ];
  return (
    <>
      <button
        type="button"
        className="model-open"
        onClick={() => {
          setOpen(true);
          dialog.current?.showModal();
        }}
      >
        <svg
          width="20"
          height="20"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          aria-hidden="true"
        >
          <path d="M12 2 22 7v10l-10 5-10-5V7zM2 7l10 5 10-5M12 12v10" />
        </svg>
        Открыть в 3D {choices.length > 0 ? ' · Сравнить' : ''}
      </button>
      {createPortal(
        <dialog
          ref={dialog}
          className="model-studio"
          data-wide={wide}
          aria-label="Просмотр 3D"
          onClose={() => setOpen(false)}
        >
          {open && (
            <>
              <header>
                <strong>Просмотр 3D</strong>
                <small>GLB · {asset.id.slice(0, 8)}</small>
                <button type="button" aria-pressed={wide} onClick={() => setWide(!wide)}>
                  {wide ? 'В окне' : 'На весь экран'}
                </button>
                <button type="button" onClick={() => dialog.current?.close()}>
                  Закрыть ×
                </button>
              </header>
              <Suspense fallback={<p>Загрузка просмотрщика…</p>}>
                <Studio source={{ scope, asset, label: 'Модель' }} choices={choices} />
              </Suspense>
            </>
          )}
        </dialog>,
        document.body,
      )}
    </>
  );
}
