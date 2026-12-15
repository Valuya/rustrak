/** Writes to Session Replay: deleting a replay with its recordings. */
import { mutationOptions } from '@tanstack/react-query';
import { orThrow } from '@/shared/api/query';
import { api } from '@/shared/api/rustrak';
import { replayQueries } from './queries';

export const replayMutations = {
  delete: (projectId: number) =>
    mutationOptions({
      mutationFn: (replayId: string) =>
        orThrow(
          api().replays.delete({
            path: { project_id: projectId, replay_id: replayId },
          }),
        ),
      // Dropped before the lists refetch: asking again for what was just
      // deleted can only answer 404.
      onSuccess: (_data, replayId, _result, { client }) => {
        for (const part of ['detail', 'recording'] as const) {
          client.removeQueries({
            queryKey: [...replayQueries.all(projectId), part, replayId],
          });
        }
      },
      meta: { invalidates: [replayQueries.all(projectId)] },
    }),
};
