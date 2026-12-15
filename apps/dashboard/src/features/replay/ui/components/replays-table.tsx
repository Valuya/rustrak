import type { ReplaySummary, ReplaysListResponse } from '@rustrak/client';
import {
  createDataTableColumnHelper,
  DataTable,
  DataTableColumnsButton,
  type DataTableQuery,
  EnvironmentIcon,
  MemberIcon,
  QueryBar,
  type QueryField,
  ReleaseIcon,
  useDataTable,
} from '@rustrak/ui';
import { type ReactNode, useMemo } from 'react';
import { useTranslations } from '@/shared/i18n/use-translations';
import { formatBytes } from '@/shared/lib/utils';
import { RelativeTime } from '@/shared/ui/components/relative-time';
import { useRouter } from '@/shared/ui/hooks/use-router';
import { formatReplayDuration, replayUserLabel } from '../../model/replay';

const column = createDataTableColumnHelper<ReplaySummary>();

/** One empty list, so the table's data is stable while the first page loads. */
const NO_REPLAYS: ReplaySummary[] = [];

/**
 * A project's replays. The first column says whose session and where it
 * began; the others are read across replays, and start, duration and errors
 * sort. Free text in the bar searches the visited URLs.
 */
export function ReplaysTable({
  projectId,
  page,
  query,
  onQueryChange,
  loading,
  environments,
  actions,
}: {
  projectId: number;
  /** Absent while the first page loads: the table draws skeleton rows. */
  page?: ReplaysListResponse;
  query: DataTableQuery;
  onQueryChange: (
    updater: (previous: DataTableQuery) => DataTableQuery,
  ) => void;
  loading: boolean;
  /** For the query bar's `environment:` suggestions. */
  environments: string[];
  /** Beside the query bar. */
  actions: ReactNode;
}) {
  const t = useTranslations('replays');
  const router = useRouter();

  const columns = useMemo(() => {
    const figure = { align: 'end' as const };
    return column.columns([
      column.display({
        id: 'replay',
        header: t('columns.replay'),
        enableHiding: false,
        enableSorting: false,
        cell: ({ row }) => {
          const replay = row.original;
          return (
            <div className="flex min-w-0 flex-col gap-0.5 py-1">
              <span className="truncate font-medium text-value">
                {replayUserLabel(replay.user) ?? t('anonymous')}
              </span>
              <span className="truncate font-mono text-fg-subtle text-meta">
                {replay.urls[0] ?? ''}
              </span>
            </div>
          );
        },
        meta: { label: t('columns.replay'), mobile: true },
      }),
      column.display({
        id: 'browser',
        header: t('columns.browser'),
        enableSorting: false,
        cell: ({ row }) => (
          <span className="truncate text-fg-secondary">
            {[row.original.browser_name, row.original.os_name]
              .filter(Boolean)
              .join(' · ') || '–'}
          </span>
        ),
        meta: { label: t('columns.browser'), width: 180 },
      }),
      column.accessor('duration_seconds', {
        id: 'duration',
        header: t('columns.duration'),
        cell: ({ getValue }) => (
          <span className="text-fg-secondary tabular-nums">
            {formatReplayDuration(getValue())}
          </span>
        ),
        meta: {
          label: t('columns.duration'),
          width: 104,
          sortLabels: { asc: t('sort.shortest'), desc: t('sort.longest') },
          ...figure,
        },
      }),
      column.accessor((replay) => replay.error_ids.length, {
        id: 'errors',
        header: t('columns.errors'),
        cell: ({ getValue }) => {
          const count = getValue();
          return (
            <span
              className={
                count > 0 ? 'text-sev-error-fg tabular-nums' : 'text-fg-ghost'
              }
            >
              {count}
            </span>
          );
        },
        meta: {
          label: t('columns.errors'),
          sortLabels: { asc: t('sort.fewest'), desc: t('sort.most') },
          width: 88,
          mobile: true,
          ...figure,
        },
      }),
      column.accessor('size', {
        id: 'size',
        header: t('columns.size'),
        enableSorting: false,
        cell: ({ getValue }) => (
          <span className="text-fg-subtle tabular-nums">
            {formatBytes(getValue())}
          </span>
        ),
        meta: { label: t('columns.size'), width: 96, ...figure },
      }),
      column.accessor('started_at', {
        id: 'started',
        header: t('columns.started'),
        cell: ({ getValue }) => (
          <span className="text-fg-secondary">
            <RelativeTime at={getValue()} />
          </span>
        ),
        meta: {
          label: t('columns.started'),
          width: 128,
          sortLabels: { asc: t('sort.oldest'), desc: t('sort.newest') },
          ...figure,
        },
      }),
    ]);
  }, [t]);

  const fields = useMemo<QueryField[]>(
    () => [
      {
        key: 'user',
        label: t('fields.user'),
        icon: MemberIcon,
        variant: 'text',
      },
      {
        key: 'environment',
        label: t('fields.environment'),
        icon: EnvironmentIcon,
        variant: 'options',
        options: environments.map((value) => ({ value, label: value })),
      },
      {
        key: 'release',
        label: t('fields.release'),
        icon: ReleaseIcon,
        variant: 'text',
      },
    ],
    [environments, t],
  );

  const table = useDataTable({
    data: page?.items ?? NO_REPLAYS,
    columns,
    rowCount: page?.total_count ?? 0,
    query,
    onQueryChange,
    getRowId: (replay) => replay.id,
    storageKey: 'replays',
    initialVisibility: { size: false },
  });

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <QueryBar
          className="min-w-0 max-sm:basis-full"
          fields={fields}
          filters={query.filters}
          search={query.search}
          placeholder={t('search')}
          onChange={(next) =>
            onQueryChange((previous) => ({
              ...previous,
              filters: next.filters,
              search: next.search,
              pagination: { ...previous.pagination, pageIndex: 0 },
            }))
          }
        />
        <div className="flex min-w-0 flex-1 items-center gap-2 sm:flex-none">
          {actions}
          <DataTableColumnsButton table={table} />
        </div>
      </div>
      <DataTable
        table={table}
        loading={!page || loading}
        className="min-h-0 flex-1"
        onRowClick={(row) =>
          router.push(`/projects/${projectId}/replays/${row.original.id}`)
        }
        empty={{ title: t('emptyFiltered') }}
      />
    </div>
  );
}
