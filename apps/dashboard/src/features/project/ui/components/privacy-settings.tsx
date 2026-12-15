import type { ProjectResponse } from '@rustrak/client';
import { SettingRow, SettingSection, Switch } from '@rustrak/ui';
import { useMutation } from '@tanstack/react-query';
import { useId, useState } from 'react';
import { toast } from 'sonner';
import { projectMutations } from '@/features/project/api/mutations';
import { useTranslations } from '@/shared/i18n/use-translations';
import { useToastFailure } from '@/shared/ui/hooks/use-toast-failure';

type Field = 'scrub_ip_addresses' | 'scrub_replays';

/**
 * What the project keeps out of what it stores: Sentry's "Prevent Storing of
 * IP Addresses" (neither the address an event came from nor the IP fields its
 * SDK sends), and the scrubbing of session replay recordings. Saved on
 * switching, like every other switch in settings.
 */
export function PrivacySettings({
  project,
  readOnly = false,
}: {
  project: ProjectResponse;
  /** Without `project:update`: shown, not changeable. */
  readOnly?: boolean;
}) {
  const t = useTranslations('projects.privacy');
  return (
    <SettingSection title={t('title')}>
      <PrivacySwitch
        project={project}
        field="scrub_ip_addresses"
        readOnly={readOnly}
        title={t('label')}
        description={t('description')}
        enabled={t('enabled')}
        disabled={t('disabled')}
      />
      <PrivacySwitch
        project={project}
        field="scrub_replays"
        readOnly={readOnly}
        title={t('replays.label')}
        description={t('replays.description')}
        enabled={t('replays.enabled')}
        disabled={t('replays.disabled')}
      />
    </SettingSection>
  );
}

function PrivacySwitch({
  project,
  field,
  readOnly,
  title,
  description,
  enabled,
  disabled,
}: {
  project: ProjectResponse;
  field: Field;
  readOnly: boolean;
  title: string;
  description: string;
  /** The toasts once saved, on and off. */
  enabled: string;
  disabled: string;
}) {
  const t = useTranslations('projects.privacy');
  const toastFailure = useToastFailure();
  const id = useId();
  const update = useMutation(projectMutations.update(project.id));
  // The project is the truth; only a choice still saving is held here.
  const [pending, setPending] = useState<boolean | null>(null);

  const toggle = (next: boolean) => {
    setPending(next);
    update.mutate(
      { [field]: next },
      {
        onSuccess: () => toast.success(next ? enabled : disabled),
        onError: (error) => toastFailure(t('saveFailed'), error),
        onSettled: () => setPending(null),
      },
    );
  };

  return (
    <SettingRow title={title} description={description} htmlFor={id}>
      <div className="flex justify-end">
        <Switch
          id={id}
          checked={pending ?? project[field]}
          disabled={readOnly || update.isPending}
          onCheckedChange={toggle}
        />
      </div>
    </SettingRow>
  );
}
