import type { IssueResponse } from '@rustrak/client';
import { Button, Dialog, DialogFooter, DialogHeader } from '@rustrak/ui';
import { useMutation } from '@tanstack/react-query';
import { issueMutations } from '@/features/issue/api/mutations';
import type { ApiError } from '@/shared/api/query';
import { useTranslations } from '@/shared/i18n/use-translations';
import { useToastFailure } from '@/shared/ui/hooks/use-toast-failure';

/**
 * The confirmation for merging a ticked batch into one issue, and the merge
 * itself: the others are deleted, so it is asked first, as a delete is.
 *
 * Open while `issues` is set. `onClose` is called on cancel and once merged;
 * `onMerged` only once merged, for the table to clear its selection.
 */
export function MergeIssuesDialog({
  issues,
  onClose,
  onMerged,
}: {
  issues: IssueResponse[] | null;
  onClose: () => void;
  onMerged: () => void;
}) {
  const t = useTranslations('issues');
  const toastFailure = useToastFailure();
  // Callbacks go on `mutate`: spread here they would replace the factory's
  // `onSuccess`, which drops the merged issues from the cache.
  const merge = useMutation(issueMutations.merge());
  const count = issues?.length ?? 0;

  const confirm = () => {
    if (!issues) return;
    merge.mutate(issues, {
      onSuccess: () => {
        onMerged();
        onClose();
      },
      onError: (error: ApiError) =>
        toastFailure(t('toasts.mergeFailed'), error),
    });
  };

  return (
    <Dialog
      alert
      open={issues !== null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogHeader
        title={t('mergeDialog.title', { count })}
        description={t('mergeDialog.description')}
        dismissible={false}
      />
      <DialogFooter>
        <Button
          variant="secondary"
          disabled={merge.isPending}
          onClick={onClose}
        >
          {t('mergeDialog.cancel')}
        </Button>
        <Button variant="primary" loading={merge.isPending} onClick={confirm}>
          {merge.isPending
            ? t('mergeDialog.merging')
            : t('mergeDialog.confirm')}
        </Button>
      </DialogFooter>
    </Dialog>
  );
}
