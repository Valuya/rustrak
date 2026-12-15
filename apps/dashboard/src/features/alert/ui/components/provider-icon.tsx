import {
  HashIcon,
  MailIcon,
  NotificationIcon,
  PayloadIcon,
  WebhookIcon,
} from '@rustrak/ui';
import { cn } from '@/shared/lib/utils';

/**
 * Google Chat: a speech bubble with its tail at the bottom left, drawn here
 * rather than borrowed from the brand. Stroked in `currentColor` and sized by
 * `className`, like the catalog glyphs beside it.
 */
function GoogleChatIcon({ className }: { className?: string }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
      // The catalog's own base: the stroke is the icon token, not a number.
      className={cn(
        'inline-block shrink-0 [stroke-width:var(--stroke-icon)]',
        className ?? 'size-icon-lg',
      )}
    >
      <path d="M4 6.5A2.5 2.5 0 0 1 6.5 4h11A2.5 2.5 0 0 1 20 6.5v7a2.5 2.5 0 0 1-2.5 2.5H10l-4.2 3.6a.5.5 0 0 1-.8-.4V16.6A2.5 2.5 0 0 1 4 14.5z" />
      <path d="M8.5 10h7" />
    </svg>
  );
}

/**
 * The mark for an alert provider.
 *
 * `NotificationIcon` is the fallback rather than a missing glyph: the server may name a
 * provider this build has never heard of, and a row with no icon reads as a
 * broken row instead of an unfamiliar one.
 */
export function ProviderIcon({
  type,
  className,
}: {
  type: string;
  className?: string;
}) {
  switch (type) {
    case 'slack':
      return <HashIcon className={className} />;
    case 'google_chat':
      return <GoogleChatIcon className={className} />;
    case 'email':
      return <MailIcon className={className} />;
    case 'webhook':
      return <WebhookIcon className={className} />;
    case 'custom_webhook':
      return <PayloadIcon className={className} />;
    default:
      return <NotificationIcon className={className} />;
  }
}
