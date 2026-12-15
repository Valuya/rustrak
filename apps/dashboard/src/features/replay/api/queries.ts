/**
 * Reads for Session Replay: the list, one replay, the replays of an issue,
 * and a replay's recording.
 */
import type { ReplaysListData } from '@rustrak/client';
import { queryOptions } from '@tanstack/react-query';
import { projectScope } from '@/shared/api/keys';
import { orThrow } from '@/shared/api/query';
import { api } from '@/shared/api/rustrak';
import { mergeSegments } from '../model/replay';

type ReplaysListQuery = NonNullable<ReplaysListData['query']>;

/** How many segments are fetched at once. */
const SEGMENT_FETCHES = 4;

export const replayQueries = {
  all: (projectId: number) => [...projectScope(projectId), 'replays'] as const,
  list: (projectId: number, query: ReplaysListQuery = {}) =>
    queryOptions({
      queryKey: [...replayQueries.all(projectId), 'list', query],
      queryFn: ({ signal }) =>
        orThrow(
          api().replays.list({
            path: { project_id: projectId },
            query,
            signal,
          }),
        ),
    }),
  detail: (projectId: number, replayId: string) =>
    queryOptions({
      queryKey: [...replayQueries.all(projectId), 'detail', replayId],
      queryFn: ({ signal }) =>
        orThrow(
          api().replays.get({
            path: { project_id: projectId, replay_id: replayId },
            signal,
          }),
        ),
    }),
  forIssue: (projectId: number, issueId: string) =>
    queryOptions({
      queryKey: [...replayQueries.all(projectId), 'issue', issueId],
      queryFn: ({ signal }) =>
        orThrow(
          api().replays.listForIssue({
            path: { project_id: projectId, issue_id: issueId },
            signal,
          }),
        ),
    }),
  /**
   * Every segment's rrweb events, merged in time order. Segments never
   * change once stored, so the recording is kept as long as the page is.
   */
  recording: (projectId: number, replayId: string, segmentIds: number[]) =>
    queryOptions({
      queryKey: [
        ...replayQueries.all(projectId),
        'recording',
        replayId,
        segmentIds,
      ],
      staleTime: Number.POSITIVE_INFINITY,
      queryFn: async ({ signal }) => {
        const segments: unknown[][] = new Array(segmentIds.length);
        let next = 0;
        const worker = async () => {
          while (next < segmentIds.length) {
            const index = next++;
            segments[index] = await orThrow(
              api().replays.getSegment({
                path: {
                  project_id: projectId,
                  replay_id: replayId,
                  segment_id: segmentIds[index] ?? 0,
                },
                signal,
              }),
            );
          }
        };
        await Promise.all(
          Array.from(
            { length: Math.min(SEGMENT_FETCHES, segmentIds.length) },
            worker,
          ),
        );
        return mergeSegments(segments);
      },
    }),
};
