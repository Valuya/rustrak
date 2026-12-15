import type { ProjectResponse, ReplaysListResponse } from '@rustrak/client';
import {
  Button,
  EmptyState,
  type FilterVariants,
  Page,
  PageHeader,
  Skeleton,
} from '@rustrak/ui';
import { noop, useQuery, useSuspenseQuery } from '@tanstack/react-query';
import { createFileRoute, Navigate } from '@tanstack/react-router';
import { useDeferredValue } from 'react';
import { projectQueries } from '@/features/project/api/queries';
import { replayQueries } from '@/features/replay/api/queries';
import { ReplaysTable } from '@/features/replay/ui/components/replays-table';
import { useTranslations } from '@/shared/i18n/use-translations';
import {
  filterValue,
  pageBeyondEnd,
  type TableSearch,
  tableSearch,
} from '@/shared/lib/table-search';
import { PageLoading } from '@/shared/ui/components/page-loading';

const PAGE_SIZE = 50;

/** What the bar takes besides free text, which searches the visited URLs. */
const VARIANTS: FilterVariants = {
  user: 'text',
  environment: 'options',
  release: 'text',
};

/** The orders the API knows; newest first unless the address says otherwise. */
const SORTS = ['started', 'duration', 'errors'] as const;
type Sort = (typeof SORTS)[number];

const table = tableSearch({
  variants: VARIANTS,
  pageSize: PAGE_SIZE,
  normalise: (query) => ({
    ...query,
    sorting: query.sorting
      .filter((s) => (SORTS as readonly string[]).includes(s.id))
      .slice(0, 1),
  }),
  defaultSort: { id: 'started', desc: true },
});

interface ReplaysSearch extends TableSearch {
  errors?: true;
}

/** The page of replays a URL shows, the same entry for loader and page. */
function replaysList(projectId: number, search: ReplaysSearch) {
  const query = table.read(search);
  const [sort] = query.sorting;
  return replayQueries.list(projectId, {
    page: query.pagination.pageIndex + 1,
    per_page: query.pagination.pageSize,
    url: query.search || undefined,
    user: filterValue(query, 'user'),
    environment: filterValue(query, 'environment'),
    release: filterValue(query, 'release'),
    with_errors: search.errors,
    sort: sort?.id as Sort | undefined,
    order: sort ? (sort.desc ? 'desc' : 'asc') : undefined,
  });
}

function validateReplaysSearch(search: Record<string, unknown>): ReplaysSearch {
  return {
    ...table.validate(search),
    errors: search.errors === true || search.errors === 'true' || undefined,
  };
}

/** A project's session replays, the latest started first. */
export const Route = createFileRoute('/_authenticated/projects/$id/replays/')({
  validateSearch: validateReplaysSearch,
  loaderDeps: ({ search }) => search,
  loader: ({ context: { queryClient }, params, deps }) => {
    void queryClient.query(replaysList(params.id, deps)).catch(noop);
    void queryClient.query(projectQueries.environments(params.id)).catch(noop);
  },
  pendingComponent: ReplaysLoading,
  component: ReplaysPage,
});

/**
 * The list follows the address a beat behind: a new search, sort or page
 * keeps the rows on screen, dimmed, until the next page is in.
 */
function ReplaysPage() {
  const { id: projectId } = Route.useParams();
  const live = Route.useSearch();
  const search = useDeferredValue(live);
  const { data: project } = useSuspenseQuery(projectQueries.detail(projectId));
  const { data: page } = useSuspenseQuery(replaysList(projectId, search));

  // A stale or shared `?page=` past the end lands on the last page.
  const last = pageBeyondEnd(
    table.read(search).pagination.pageIndex + 1,
    page.total_pages,
  );
  if (search === live && last !== false) {
    return (
      <Navigate
        to="/projects/$id/replays"
        params={{ id: projectId }}
        search={{ ...search, page: last }}
        replace
      />
    );
  }
  return (
    <ReplaysScreen project={project} page={page} loading={search !== live} />
  );
}

function ReplaysLoading() {
  return (
    <PageLoading>
      <ReplaysScreen loading />
    </PageLoading>
  );
}

function ReplaysScreen({
  project,
  page,
  loading,
}: {
  project?: ProjectResponse;
  page?: ReplaysListResponse;
  loading: boolean;
}) {
  const t = useTranslations('replays');
  const { id: projectId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = Route.useNavigate();
  const query = table.read(search);
  const errors = search.errors ?? false;

  // Suggestions for the bar; the list does not wait for them. The skeleton
  // reads nothing, so it does not cancel the loader's request.
  const environments =
    useQuery({
      ...projectQueries.environments(projectId),
      enabled: !!project,
      subscribed: !!project,
    }).data ?? [];

  const filtered = query.search !== '' || query.filters.length > 0 || errors;

  return (
    <div className="flex h-full flex-col">
      {project ? (
        <title>{t('listTitle', { project: project.name })}</title>
      ) : null}
      <PageHeader
        title={t('title')}
        summary={
          project && page
            ? [project.name, t('count', { count: page.total_count })]
            : [<Skeleton key="summary" className="h-4 w-56" />]
        }
      />
      {page && page.total_count === 0 && !filtered && !loading ? (
        <EmptyState
          title={t('empty.title')}
          description={t('empty.description')}
        />
      ) : (
        <Page scroll={false}>
          <ReplaysTable
            projectId={projectId}
            page={page}
            query={query}
            loading={loading}
            environments={environments}
            onQueryChange={(updater) =>
              navigate({
                search: (prev) => ({ ...prev, ...table.apply(updater, prev) }),
              })
            }
            actions={
              <Button
                variant={errors ? 'primary' : 'secondary'}
                aria-pressed={errors}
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
        </Page>
      )}
    </div>
  );
}
