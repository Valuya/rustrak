import { Button } from '@rustrak/ui';
import { useRef, useState } from 'react';
import { useTranslations } from '@/shared/i18n/use-translations';

/**
 * A mobile replay: one video per segment, played one after the other. The
 * browser's own controls work within a segment; the next one starts when
 * the last ends, and the buttons move between them.
 */
export function VideoPlayer({
  videos,
}: {
  videos: readonly { segmentId: number; url: string }[];
}) {
  const t = useTranslations('replays.video');
  const [index, setIndex] = useState(0);
  const [failed, setFailed] = useState(false);
  const video = useRef<HTMLVideoElement>(null);
  // Set when the move to the next segment came from the last one ending:
  // that one plays on, a click on the buttons does not start playing.
  const continuing = useRef(false);
  const current = videos[index];
  if (!current) return null;

  const go = (next: number, play: boolean) => {
    continuing.current = play;
    setFailed(false);
    setIndex(next);
  };

  return (
    <div className="flex flex-col gap-3">
      <div className="overflow-hidden rounded-lg border border-border-subtle bg-black">
        {failed ? (
          <p className="p-6 text-center text-sm text-fg-subtle">
            {t('failed')}
          </p>
        ) : (
          <video
            ref={video}
            src={current.url}
            controls
            playsInline
            preload="auto"
            className="mx-auto block max-h-[70vh] w-auto max-w-full"
            onLoadedData={() => {
              if (continuing.current) {
                continuing.current = false;
                void video.current?.play().catch(() => {});
              }
            }}
            onEnded={() => {
              if (index < videos.length - 1) go(index + 1, true);
            }}
            onError={() => setFailed(true)}
          >
            <track kind="captions" />
          </video>
        )}
      </div>
      <div className="flex items-center justify-between gap-3 text-sm text-fg-subtle">
        <Button
          variant="secondary"
          size="sm"
          disabled={index === 0}
          onClick={() => go(index - 1, false)}
        >
          {t('previous')}
        </Button>
        <span>
          {t('segment', { current: index + 1, total: videos.length })}
        </span>
        <Button
          variant="secondary"
          size="sm"
          disabled={index === videos.length - 1}
          onClick={() => go(index + 1, false)}
        >
          {t('next')}
        </Button>
      </div>
    </div>
  );
}
