import { Button, Checkbox, RailBlock } from '@rustrak/ui';
import { useMutation, useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import { toast } from 'sonner';
import { issueMutations } from '@/features/issue/api/mutations';
import { issueQueries } from '@/features/issue/api/queries';
import type { ApiError } from '@/shared/api/query';
import { useTranslations } from '@/shared/i18n/use-translations';
import { useToastFailure } from '@/shared/ui/hooks/use-toast-failure';

/**
 * The grouping hashes an issue holds, as Sentry's Merged Issues tab, with
 * Unmerge: the ticked ones leave for a new issue, with their events.
 *
 * Shown only when there is more than one: a single hash cannot be split
 * off, the issue would be left without any.
 */
export function IssueHashes({
  projectId,
  issueId,
  editable,
}: {
  projectId: number;
  issueId: string;
  /** Whether the reader may change the issue. */
  editable: boolean;
}) {
  const t = useTranslations('issues');
  const toastFailure = useToastFailure();
  const hashes = useQuery(issueQueries.hashes(projectId, issueId)).data ?? [];
  const unmerge = useMutation(issueMutations.unmerge(projectId, issueId));
  const [ticked, setTicked] = useState<ReadonlySet<string>>(new Set());

  if (hashes.length < 2) return null;

  const toggle = (hash: string, on: boolean) => {
    const next = new Set(ticked);
    if (on) next.add(hash);
    else next.delete(hash);
    setTicked(next);
  };
  // Every hash ticked would leave the issue empty: the server refuses it.
  const canUnmerge = editable && ticked.size > 0 && ticked.size < hashes.length;

  const confirm = () =>
    unmerge.mutate([...ticked], {
      onSuccess: () => {
        setTicked(new Set());
        toast.success(t('hashes.unmerged', { count: ticked.size }));
      },
      onError: (error: ApiError) =>
        toastFailure(t('hashes.unmergeFailed'), error),
    });

  return (
    <RailBlock title={t('detail.hashes')}>
      <ul className="flex flex-col gap-2">
        {hashes.map((grouping) => (
          <li
            key={grouping.grouping_key_hash}
            className="flex items-start gap-2"
          >
            {editable ? (
              <Checkbox
                aria-label={t('hashes.select')}
                checked={ticked.has(grouping.grouping_key_hash)}
                onCheckedChange={(on) =>
                  toggle(grouping.grouping_key_hash, on === true)
                }
              />
            ) : null}
            <span
              className="min-w-0 break-all font-mono text-xs text-fg-muted"
              title={grouping.grouping_key}
            >
              {grouping.grouping_key_hash.slice(0, 12)}
            </span>
          </li>
        ))}
      </ul>
      {editable ? (
        <Button
          className="mt-3"
          size="sm"
          variant="secondary"
          disabled={!canUnmerge}
          loading={unmerge.isPending}
          onClick={confirm}
        >
          {unmerge.isPending ? t('hashes.unmerging') : t('hashes.unmerge')}
        </Button>
      ) : null}
    </RailBlock>
  );
}
