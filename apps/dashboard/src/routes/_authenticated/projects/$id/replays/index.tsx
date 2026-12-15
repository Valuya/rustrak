import type { ReplaysListResponse } from '@rustrak/client';
import { Button, EmptyState, Page, PageHeader, Skeleton } from '@rustrak/ui';
import { noop, useSuspenseQuery } from '@tanstack/react-query';
import { createFileRoute } from '@tanstack/react-router';
import { type ReactNode, useDeferredValue } from 'react';
import { projectQueries } from '@/features/project/api/queries';
import { replayQueries } from '@/features/replay/api/queries';
import { ReplayList } from '@/features/replay/ui/components/replay-list';
import { useTranslations } from '@/shared/i18n/use-translations';
import { searchPage } from '@/shared/lib/search-params';
import { PageLoading } from '@/shared/ui/components/page-loading';

const PAGE_SIZE = 50;

function replayList(projectId: number, page: number, withErrors: boolean) {
  return replayQueries.list(projectId, {
    page,
    per_page: PAGE_SIZE,
    with_errors: withErrors || undefined,
  });
}

/** A project's session replays, the latest started first. */
export const Route = createFileRoute('/_authenticated/projects/$id/replays/')({
  validateSearch: (search: Record<string, unknown>) => ({
    page: searchPage(search.page),
    errors: search.errors === true || search.errors === 'true' || undefined,
  }),
  loaderDeps: ({ search }) => ({
    page: search.page ?? 1,
    errors: search.errors ?? false,
  }),
  loader: ({ context: { queryClient }, params, deps }) => {
    void queryClient
      .query(replayList(params.id, deps.page, deps.errors))
      .catch(noop);
  },
  pendingComponent: ReplaysLoading,
  component: ReplaysPage,
});

function ReplaysPage() {
  const t = useTranslations('replays');
  const { id: projectId } = Route.useParams();
  const live = Route.useSearch();
  const search = useDeferredValue(live);
  const page = search.page ?? 1;
  const { data: project } = useSuspenseQuery(projectQueries.detail(projectId));
  const { data: replays } = useSuspenseQuery(
    replayList(projectId, page, search.errors ?? false),
  );
  return (
    <ReplaysFrame
      summary={[project.name, t('count', { count: replays.total_count })]}
    >
      <title>{t('listTitle', { project: project.name })}</title>
      <ReplaysBody
        projectId={projectId}
        replays={replays}
        page={page}
        dimmed={search !== live}
      />
    </ReplaysFrame>
  );
}

function ReplaysBody({
  projectId,
  replays,
  page,
  dimmed,
}: {
  projectId: number;
  replays: ReplaysListResponse;
  page: number;
  dimmed: boolean;
}) {
  const t = useTranslations('replays');
  const navigate = Route.useNavigate();
  if (replays.total_count === 0) {
    return (
      <EmptyState
        title={t('empty.title')}
        description={t('empty.description')}
      />
    );
  }
  return (
    <Page>
      <div className={dimmed ? 'opacity-60' : undefined}>
        <ReplayList
          replays={replays.items}
          href={(r) => `/projects/${projectId}/replays/${r.id}`}
        />
      </div>
      {replays.total_pages > 1 ? (
        <div className="mt-4 flex items-center justify-end gap-2 text-sm">
          <Button
            variant="secondary"
            disabled={page <= 1}
            onClick={() =>
              navigate({ search: (prev) => ({ ...prev, page: page - 1 }) })
            }
          >
            {t('newer')}
          </Button>
          <span className="tabular-nums text-fg-subtle">
            {t('pageOf', { page, pages: replays.total_pages })}
          </span>
          <Button
            variant="secondary"
            disabled={page >= replays.total_pages}
            onClick={() =>
              navigate({ search: (prev) => ({ ...prev, page: page + 1 }) })
            }
          >
            {t('older')}
          </Button>
        </div>
      ) : null}
    </Page>
  );
}

function ReplaysLoading() {
  return (
    <PageLoading>
      <ReplaysFrame summary={[<Skeleton key="summary" className="h-4 w-56" />]}>
        <Page>
          <Skeleton className="h-64 w-full" />
        </Page>
      </ReplaysFrame>
    </PageLoading>
  );
}

function ReplaysFrame({
  summary,
  children,
}: {
  summary: ReactNode[];
  children: ReactNode;
}) {
  const t = useTranslations('replays');
  const navigate = Route.useNavigate();
  const errors = Route.useSearch().errors ?? false;
  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title={t('title')}
        summary={summary}
        actions={
          <Button
            variant={errors ? 'primary' : 'secondary'}
            onClick={() =>
              navigate({
                search: (prev) => ({
                  ...prev,
                  errors: errors ? undefined : true,
                  page: undefined,
                }),
              })
            }
          >
            {t('withErrors')}
          </Button>
        }
      />
      {children}
    </div>
  );
}
