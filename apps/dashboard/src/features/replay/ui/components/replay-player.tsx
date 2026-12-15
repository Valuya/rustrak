import { useEffect, useRef, useState } from 'react';
import { useTranslations } from '@/shared/i18n/use-translations';
import type { RrwebEvent } from '../../model/replay';

type PlayerHandle = { $destroy: () => void; triggerResize: () => void };

/**
 * rrweb's player over a replay's events. The player and its styles are
 * loaded only when a replay is opened, so no other page pays for them.
 */
export function ReplayPlayer({ events }: { events: RrwebEvent[] }) {
  const t = useTranslations('replays');
  const target = useRef<HTMLDivElement>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let player: PlayerHandle | null = null;
    let cancelled = false;
    const element = target.current;
    if (!element) return;
    void Promise.all([
      import('rrweb-player'),
      import('rrweb-player/dist/style.css'),
    ])
      .then(([{ default: Player }]) => {
        if (cancelled) return;
        const width = Math.max(320, element.clientWidth);
        player = new Player({
          target: element,
          props: {
            // The player keeps a copy: React's array stays untouched.
            events: events.map((e) => ({ ...e })) as never,
            width,
            height: Math.round((width * 9) / 16),
            autoPlay: false,
            skipInactive: true,
            showController: true,
            mouseTail: false,
          },
        }) as unknown as PlayerHandle;
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });
    return () => {
      cancelled = true;
      player?.$destroy();
      element.replaceChildren();
    };
  }, [events]);

  if (failed) {
    return <p className="text-sm text-fg-subtle">{t('playerFailed')}</p>;
  }
  return (
    <div
      ref={target}
      className="replay-player w-full overflow-hidden rounded-lg border border-border-subtle bg-surface"
    />
  );
}
