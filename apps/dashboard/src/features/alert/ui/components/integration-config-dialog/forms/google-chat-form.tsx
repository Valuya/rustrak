import { SettingSection } from '@rustrak/ui';
import { useMemo } from 'react';
import { filledCredentials } from '@/features/alert/lib/credentials';
import {
  GOOGLE_CHAT_FIELD_MAP,
  type GoogleChatFormData,
  googleChatDefaults,
  googleChatFormSchema,
} from '@/features/alert/model/integration-forms';
import { useIntegrationSubmit } from '@/features/alert/ui/hooks/use-integration-submit';
import { useTranslations } from '@/shared/i18n/use-translations';
import { revalidateLogic, useAppForm } from '@/shared/ui/components/app-form';
import { ConfigFooter } from '../fields/config-footer';
import { EnabledField } from '../fields/enabled-field';
import { DeleteSection, TestRow } from '../fields/form-chrome';
import { NameField } from '../fields/name-field';
import { TextInputField } from '../fields/text-input-field';
import type { ConfigFormProps } from '../provider-form';

/**
 * A Google Chat space's incoming webhook. One field that matters, and it is a
 * secret: the URL carries the webhook's key and token, so the server never
 * returns it and the input stays masked and empty on edit.
 */
export function GoogleChatForm({
  onOpenChange,
  existingIntegration,
  onTest,
  onDelete,
  isPending: parentPending,
}: ConfigFormProps) {
  const t = useTranslations('alerts');

  const globalT = useTranslations();

  // Seeded at mount, never re-seeded: the page keys the form by the
  // integration it edits, so another one is a fresh mount.
  const schema = useMemo(() => googleChatFormSchema(t), [t]);
  const form = useAppForm({
    defaultValues: googleChatDefaults(existingIntegration),
    validationLogic: revalidateLogic(),
    validators: { onDynamic: schema },
    onSubmit: ({ value }) => submit(value),
  });

  const { submit, isPending } = useIntegrationSubmit<GoogleChatFormData>({
    form,
    existingIntegration,
    providerType: 'google_chat',
    // A blank URL on edit falls out of `filledCredentials`, which is what
    // "leave the stored webhook alone" looks like on the wire.
    credentials: (data) =>
      filledCredentials({ webhook_url: data.webhook_url?.trim() }),
    fieldMap: GOOGLE_CHAT_FIELD_MAP,
    labels: {
      name: t('common.fieldName'),
      webhook_url: t('googleChat.fieldWebhookUrl'),
    },
    messages: {
      saveFailed: t('googleChat.saveFailed'),
      created: t('googleChat.created'),
      updated: t('googleChat.updated'),
    },
    t: globalT,
    onSaved: () => onOpenChange(false),
  });

  const isLoading = isPending || parentPending;

  return (
    <form.AppForm>
      <form.Form>
        <SettingSection title={t('page.general')}>
          <form.AppField name="name">
            {() => (
              <NameField
                placeholder={t('googleChat.namePlaceholder')}
                disabled={isLoading}
              />
            )}
          </form.AppField>
          <form.AppField name="is_enabled">
            {() => <EnabledField disabled={isLoading} />}
          </form.AppField>
        </SettingSection>

        <SettingSection
          title={t('page.connection')}
          description={t('googleChat.description')}
        >
          <form.AppField name="webhook_url">
            {() => (
              <TextInputField
                label={
                  existingIntegration
                    ? `${t('googleChat.webhookUrlLabel')} ${t('slack.tokenLabelSuffix')}`
                    : t('googleChat.webhookUrlLabel')
                }
                placeholder={t('googleChat.webhookUrlPlaceholder')}
                description={t('googleChat.webhookUrlDescription')}
                type="password"
                disabled={isLoading}
              />
            )}
          </form.AppField>
          {existingIntegration ? (
            <TestRow
              hint={t('googleChat.testHint')}
              disabled={isLoading}
              onTest={() => onTest(existingIntegration)}
            />
          ) : null}
        </SettingSection>

        {existingIntegration ? (
          <DeleteSection
            integration={existingIntegration}
            disabled={isLoading}
            onDelete={onDelete}
          />
        ) : null}

        <ConfigFooter
          submitLabel={
            existingIntegration
              ? t('common.saveChanges')
              : t('googleChat.addIntegration')
          }
          isLoading={isLoading}
          onCancel={() => onOpenChange(false)}
          error={<form.RootError />}
        />
      </form.Form>
    </form.AppForm>
  );
}
