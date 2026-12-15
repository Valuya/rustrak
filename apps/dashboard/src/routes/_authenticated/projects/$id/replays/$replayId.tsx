import type { ReplayDetail } from '@rustrak/client';
import { Button, Page, PageHeader, Skeleton } from '@rustrak/ui';
import {
  noop,
  useMutation,
  useQuery,
  useSuspenseQuery,
} from '@tanstack/react-query';
import { createFileRoute } from '@tanstack/react-router';
import { projectQueries } from '@/features/project/api/queries';
import { replayMutations } from '@/features/replay/api/mutations';
import { replayQueries } from '@/features/replay/api/queries';
import {
  canReplay,
  formatReplayDuration,
  replayUserLabel,
  videoSegments,
} from '@/features/replay/model/replay';
import { ReplayPlayer } from '@/features/replay/ui/components/replay-player';
import { VideoPlayer } from '@/features/replay/ui/components/video-player';
import { useTranslations } from '@/shared/i18n/use-translations';
import { formatBytes } from '@/shared/lib/utils';
import { Link } from '@/shared/ui/components/link';
import { PageLoading } from '@/shared/ui/components/page-loading';
import { RelativeTime } from '@/shared/ui/components/relative-time';
import { usePermissions } from '@/shared/ui/hooks/use-permissions';

/** One replay: the player, who and where, and the errors it holds. */
export const Route = createFileRoute(
  '/_authenticated/projects/$id/replays/$replayId',
)({
  loader: ({ context: { queryClient }, params }) => {
    void queryClient
      .query(replayQueries.detail(params.id, params.replayId))
      .catch(noop);
  },
  pendingComponent: ReplayLoading,
  component: ReplayPage,
});

function ReplayPage() {
  const t = useTranslations('replays');
  const { id: projectId, replayId } = Route.useParams();
  const { data: project } = useSuspenseQuery(projectQueries.detail(projectId));
  const { data: replay } = useSuspenseQuery(
    replayQueries.detail(projectId, replayId),
  );
  const navigate = Route.useNavigate();
  const remove = useMutation(replayMutations.delete(projectId));
  const canDelete = usePermissions().can('replays', 'delete', projectId);
  const who = replayUserLabel(replay.user) ?? t('anonymous');
  return (
    <div className="flex h-full flex-col overflow-y-auto">
      <title>{t('detailTitle', { user: who, project: project.name })}</title>
      <PageHeader
        title={who}
        summary={[
          <RelativeTime key="at" at={replay.started_at} />,
          formatReplayDuration(replay.duration_seconds),
          t('segments', { count: replay.segment_count }),
          formatBytes(replay.size),
        ]}
        actions={
          canDelete ? (
            <Button
              variant="secondary"
              disabled={remove.isPending}
              onClick={() => {
                if (!window.confirm(t('deleteConfirm'))) return;
                remove.mutate(replayId, {
                  onSuccess: () =>
                    navigate({
                      to: '/projects/$id/replays',
                      params: { id: projectId },
                      search: { page: undefined, errors: undefined },
                    }),
                });
              }}
            >
              {t('delete')}
            </Button>
          ) : null
        }
      />
      <Page>
        <div className="flex flex-col gap-6 lg:flex-row">
          <div className="min-w-0 flex-1">
            <Screen projectId={projectId} replay={replay} />
          </div>
          <ReplayFacts projectId={projectId} replay={replay} />
        </div>
      </Page>
    </div>
  );
}

/** A mobile replay's videos, or a web replay rebuilt from its recording. */
function Screen({
  projectId,
  replay,
}: {
  projectId: number;
  replay: ReplayDetail;
}) {
  const videos = videoSegments(projectId, replay);
  if (videos.length > 0) return <VideoPlayer videos={videos} />;
  return <Recording projectId={projectId} replay={replay} />;
}

function Recording({
  projectId,
  replay,
}: {
  projectId: number;
  replay: ReplayDetail;
}) {
  const t = useTranslations('replays');
  const recording = useQuery(
    replayQueries.recording(
      projectId,
      replay.id,
      replay.segments.map((s) => s.segment_id),
    ),
  );
  if (recording.isPending) return <Skeleton className="aspect-video w-full" />;
  if (recording.isError) {
    return <p className="text-sm text-sev-error-fg">{t('recordingFailed')}</p>;
  }
  if (!canReplay(recording.data)) {
    return <p className="text-sm text-fg-subtle">{t('noSnapshot')}</p>;
  }
  return <ReplayPlayer events={recording.data} />;
}

function ReplayFacts({
  projectId,
  replay,
}: {
  projectId: number;
  replay: ReplayDetail;
}) {
  const t = useTranslations('replays');
  const facts: [string, string | null][] = [
    [t('facts.type'), t(`type.${replay.replay_type}`)],
    [t('facts.environment'), replay.environment || null],
    [t('facts.release'), replay.release || null],
    [
      t('facts.browser'),
      [replay.browser_name, replay.browser_version].filter(Boolean).join(' ') ||
        null,
    ],
    [
      t('facts.os'),
      [replay.os_name, replay.os_version].filter(Boolean).join(' ') || null,
    ],
    [t('facts.device'), replay.device_name],
  ];
  return (
    <aside className="flex w-full shrink-0 flex-col gap-5 text-sm lg:w-80">
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5">
        {facts
          .filter(([, value]) => value)
          .map(([label, value]) => (
            <div key={label} className="contents">
              <dt className="text-fg-subtle">{label}</dt>
              <dd className="truncate">{value}</dd>
            </div>
          ))}
      </dl>
      <section>
        <h2 className="mb-1.5 font-medium">
          {t('errorsTitle', { count: replay.events.length })}
        </h2>
        {replay.events.length === 0 ? (
          <p className="text-fg-subtle">
            {replay.error_ids.length > 0
              ? t('errorsNotStored', { count: replay.error_ids.length })
              : t('noErrors')}
          </p>
        ) : (
          <ul className="flex flex-col gap-1">
            {replay.events.map((event) => (
              <li key={event.id}>
                <Link
                  href={`/projects/${projectId}/issues/${event.issue_id}/events/${event.id}`}
                  className="block truncate text-fg-brand hover:underline"
                >
                  {event.title}
                </Link>
              </li>
            ))}
          </ul>
        )}
      </section>
      {replay.urls.length > 0 ? (
        <section>
          <h2 className="mb-1.5 font-medium">{t('pages')}</h2>
          <ul className="flex flex-col gap-1 font-mono text-xs">
            {replay.urls.map((url) => (
              <li key={url} className="truncate" title={url}>
                {url}
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </aside>
  );
}

function ReplayLoading() {
  return (
    <PageLoading>
      <div className="flex h-full flex-col">
        <PageHeader
          title={<Skeleton className="h-6 w-48" />}
          summary={[<Skeleton key="summary" className="h-4 w-56" />]}
        />
        <Page>
          <Skeleton className="aspect-video w-full" />
        </Page>
      </div>
    </PageLoading>
  );
}
