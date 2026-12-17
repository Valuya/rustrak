import { Button, Dialog, DialogFooter, DialogHeader } from '@rustrak/ui';
import { useTranslations } from '@/shared/i18n/use-translations';

/**
 * The confirmation for merging a ticked batch into one issue: the others are
 * deleted, so it is asked first, as a delete is.
 */
export function MergeIssuesDialog({
  open,
  onOpenChange,
  count,
  isPending,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  count: number;
  isPending: boolean;
  onConfirm: () => void;
}) {
  const t = useTranslations('issues');

  return (
    <Dialog alert open={open} onOpenChange={onOpenChange}>
      <DialogHeader
        title={t('mergeDialog.title', { count })}
        description={t('mergeDialog.description')}
        dismissible={false}
      />
      <DialogFooter>
        <Button
          variant="secondary"
          disabled={isPending}
          onClick={() => onOpenChange(false)}
        >
          {t('mergeDialog.cancel')}
        </Button>
        <Button variant="primary" loading={isPending} onClick={onConfirm}>
          {isPending ? t('mergeDialog.merging') : t('mergeDialog.confirm')}
        </Button>
      </DialogFooter>
    </Dialog>
  );
}
