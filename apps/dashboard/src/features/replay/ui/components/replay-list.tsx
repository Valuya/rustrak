import type { ReplaySummary } from '@rustrak/client';
import { useTranslations } from '@/shared/i18n/use-translations';
import { formatBytes } from '@/shared/lib/utils';
import { Link } from '@/shared/ui/components/link';
import { RelativeTime } from '@/shared/ui/components/relative-time';
import { formatReplayDuration, replayUserLabel } from '../../model/replay';

/**
 * Replays, one row each: who, where it started, how long, and the errors the
 * SDK saw during it. `href` says where a row leads.
 */
export function ReplayList({
  replays,
  href,
}: {
  replays: ReplaySummary[];
  href: (replay: ReplaySummary) => string;
}) {
  const t = useTranslations('replays');
  return (
    <ul className="divide-y divide-border-subtle text-sm">
      {replays.map((replay) => (
        <li key={replay.id}>
          <Link
            href={href(replay)}
            className="flex items-center gap-4 px-1 py-2.5 hover:bg-surface-hover"
          >
            <span className="min-w-0 flex-1">
              <span className="block truncate font-medium">
                {replayUserLabel(replay.user) ?? t('anonymous')}
              </span>
              <span className="block truncate font-mono text-xs text-fg-subtle">
                {replay.urls[0] ?? ''}
              </span>
            </span>
            <span className="hidden shrink-0 text-xs text-fg-subtle md:block">
              {[replay.browser_name, replay.os_name]
                .filter(Boolean)
                .join(' · ')}
            </span>
            <span className="w-16 shrink-0 text-right tabular-nums">
              {formatReplayDuration(replay.duration_seconds)}
            </span>
            <span
              className={
                replay.error_ids.length > 0
                  ? 'w-20 shrink-0 text-right text-sev-error-fg'
                  : 'w-20 shrink-0 text-right text-fg-subtle'
              }
            >
              {t('errors', { count: replay.error_ids.length })}
            </span>
            <span className="hidden w-16 shrink-0 text-right tabular-nums text-fg-subtle lg:block">
              {formatBytes(replay.size)}
            </span>
            <span className="w-24 shrink-0 text-right text-fg-subtle">
              <RelativeTime at={replay.started_at} style="short" />
            </span>
          </Link>
        </li>
      ))}
    </ul>
  );
}
