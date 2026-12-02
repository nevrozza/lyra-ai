import { useMutation, useIsMutating } from '@tanstack/react-query';
import { useState } from 'react';
import { writeProject } from '../api/write';
import { scopeKey, type ProjectWrite, type Scope } from '../api/scope';
import { canWrite } from './connections';
import { keys, queries, queueInvalidation } from './query';

export function useProjectMutation(scope: Scope) {
  const key = [...scopeKey(scope), 'project-mutation'];
  const pending = useIsMutating({ mutationKey: key, exact: true }) > 0;
  const [error, setError] = useState('');
  const mutation = useMutation({
    mutationKey: key,
    mutationFn: ({ path, body, target }: { path: ProjectWrite; body: unknown; target: Scope }) => writeProject<unknown>(target, path, body),
    retry: false,
    onSettled: (_data, _error, input) => {
      if (input.path === '/projects/pick-folder') return;
      const catalog = keys.projects(input.target);
      queueInvalidation(catalog, { queryKey: catalog });
      const history = keys.histories(input.target);
      queueInvalidation(history, { queryKey: history });
      if (input.path.startsWith('/projects/groups/')) {
        const group = [...scopeKey(input.target), 'group'];
        queueInvalidation(group, { queryKey: group });
      }
    },
  });
  async function perform<T = unknown>(path: ProjectWrite, body: unknown): Promise<T | undefined> {
    if (!canWrite(scope) || queries.isMutating({ mutationKey: key, exact: true })) return undefined;
    setError('');
    try {
      return await mutation.mutateAsync({ path, body, target: scope }) as T;
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
      return undefined;
    }
  }
  return { pending, error, perform };
}
