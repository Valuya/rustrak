/**
 * Session Replay: which replay an error happened in, and how a replay reads
 * in a list. No React, no router.
 */

/** A 32-digit replay id in the UUID form the API takes, or `null`. */
export function replayUuid(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const hex = raw.replace(/-/g, '').toLowerCase();
  if (!/^[0-9a-f]{32}$/.test(hex)) return null;
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/**
 * The replay an event happened in: its `contexts.replay.replay_id`, else the
 * `replayId` tag the browser SDK sets, as Sentry reads them.
 */
export function eventReplayId(event: Record<string, unknown>): string | null {
  const contexts = event.contexts as
    | { replay?: { replay_id?: unknown } }
    | undefined;
  const fromContext = replayUuid(contexts?.replay?.replay_id);
  if (fromContext) return fromContext;
  const tags = event.tags;
  const tagged = (key: string): unknown => {
    if (Array.isArray(tags)) {
      const pair = tags.find(
        (t): t is [string, unknown] => Array.isArray(t) && t[0] === key,
      );
      return pair?.[1];
    }
    if (tags && typeof tags === 'object') {
      return (tags as Record<string, unknown>)[key];
    }
    return undefined;
  };
  return (
    replayUuid(tagged('replayId')) ?? replayUuid(tagged('sentry.replay.id'))
  );
}

/** `m:ss`, or `h:mm:ss` from an hour. */
export function formatReplayDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rest = String(s % 60).padStart(2, '0');
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${rest}` : `${m}:${rest}`;
}

/** Who a replay was of, the most telling way the SDK named them. */
export function replayUserLabel(user: {
  id: string | null;
  email: string | null;
  username: string | null;
  ip_address: string | null;
}): string | null {
  return user.email ?? user.username ?? user.id ?? user.ip_address;
}

/** An rrweb event, as far as the player needs to know. */
export interface RrwebEvent {
  type: number;
  timestamp: number;
  data?: unknown;
}

/**
 * Below this a timestamp is in seconds: the SDK's own custom events
 * (`performanceSpan`) are, where rrweb's are in milliseconds.
 */
const SECONDS_BELOW = 1e11;

/**
 * Every segment's events in one list, ordered by time in milliseconds:
 * segments can arrive out of order, and rrweb needs a meta and a full
 * snapshot before the rest.
 */
export function mergeSegments(segments: readonly unknown[][]): RrwebEvent[] {
  const events: RrwebEvent[] = [];
  for (const segment of segments) {
    for (const event of segment) {
      if (
        event &&
        typeof event === 'object' &&
        typeof (event as RrwebEvent).type === 'number' &&
        typeof (event as RrwebEvent).timestamp === 'number'
      ) {
        const { timestamp } = event as RrwebEvent;
        events.push(
          timestamp < SECONDS_BELOW
            ? { ...(event as RrwebEvent), timestamp: timestamp * 1000 }
            : (event as RrwebEvent),
        );
      }
    }
  }
  return events.sort((a, b) => a.timestamp - b.timestamp);
}

/** rrweb's `FullSnapshot`: without one there is nothing to replay. */
export const FULL_SNAPSHOT = 2;

export function canReplay(events: readonly RrwebEvent[]): boolean {
  return events.some((e) => e.type === FULL_SNAPSHOT);
}

/**
 * A mobile replay's segments with a video, in order, and where each video
 * is served. A web replay has none: its screen is rebuilt from the
 * recording instead. The address is the dashboard's own origin, so the
 * session cookie goes with it and the browser asks for ranges itself.
 */
export function videoSegments(
  projectId: number,
  replay: {
    id: string;
    segments: readonly { segment_id: number; video_size: number | null }[];
  },
): { segmentId: number; url: string }[] {
  return replay.segments
    .filter((s) => s.video_size != null)
    .map((s) => s.segment_id)
    .sort((a, b) => a - b)
    .map((segmentId) => ({
      segmentId,
      url: `/api/projects/${projectId}/replays/${encodeURIComponent(replay.id)}/segments/${segmentId}/video`,
    }));
}
