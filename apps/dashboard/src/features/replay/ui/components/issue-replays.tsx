import type { ReplaySummary } from '@rustrak/client';
import { useTranslations } from '@/shared/i18n/use-translations';
import { Link } from '@/shared/ui/components/link';
import { ReplayList } from './replay-list';

/**
 * The replays around an event: the one recording it, when the SDK linked
 * one, then every replay that saw an error of the same issue.
 */
export function IssueReplays({
  projectId,
  replayId,
  replays,
}: {
  projectId: number;
  /** The event's own replay, as its `contexts.replay` names it. */
  replayId: string | null;
  replays: ReplaySummary[];
}) {
  const t = useTranslations('replays');
  const href = (id: string) => `/projects/${projectId}/replays/${id}`;
  const others = replays.filter((r) => r.id !== replayId);
  return (
    <div className="flex flex-col gap-3">
      {replayId && (
        <Link
          href={href(replayId)}
          className="text-sm font-medium text-fg-brand hover:underline"
        >
          {t('watchEventReplay')}
        </Link>
      )}
      {others.length > 0 && (
        <ReplayList replays={others} href={(replay) => href(replay.id)} />
      )}
    </div>
  );
}
