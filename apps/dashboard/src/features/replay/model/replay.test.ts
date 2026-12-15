import { describe, expect, it } from 'vitest';
import {
  canReplay,
  eventReplayId,
  formatReplayDuration,
  mergeSegments,
  replayUserLabel,
  replayUuid,
  videoSegments,
} from './replay';

const ID = '36b75d9fa11f45459412a96c41bdf691';
const UUID = '36b75d9f-a11f-4545-9412-a96c41bdf691';

describe('replayUuid', () => {
  it('reads either form and refuses anything else', () => {
    expect(replayUuid(ID)).toBe(UUID);
    expect(replayUuid(UUID.toUpperCase())).toBe(UUID);
    expect(replayUuid('nope')).toBeNull();
    expect(replayUuid(42)).toBeNull();
  });
});

describe('eventReplayId', () => {
  it('takes the replay context first, then the tags', () => {
    expect(eventReplayId({ contexts: { replay: { replay_id: ID } } })).toBe(
      UUID,
    );
    expect(eventReplayId({ tags: { replayId: ID } })).toBe(UUID);
    expect(eventReplayId({ tags: [['sentry.replay.id', ID]] })).toBe(UUID);
    expect(eventReplayId({ tags: { replayId: 'x' } })).toBeNull();
    expect(eventReplayId({})).toBeNull();
  });
});

describe('formatReplayDuration', () => {
  it('writes minutes and seconds, and hours from one', () => {
    expect(formatReplayDuration(0)).toBe('0:00');
    expect(formatReplayDuration(65)).toBe('1:05');
    expect(formatReplayDuration(3723)).toBe('1:02:03');
  });
});

describe('replayUserLabel', () => {
  it('prefers the email, then the name, the id and the address', () => {
    const none = { id: null, email: null, username: null, ip_address: null };
    expect(replayUserLabel({ ...none, id: '42', email: 'a@b.test' })).toBe(
      'a@b.test',
    );
    expect(replayUserLabel({ ...none, ip_address: '203.0.113.7' })).toBe(
      '203.0.113.7',
    );
    expect(replayUserLabel(none)).toBeNull();
  });
});

describe('mergeSegments', () => {
  it("puts the SDK's events in seconds on rrweb's milliseconds", () => {
    const events = mergeSegments([
      [
        { type: 4, timestamp: 1_700_000_010_000 },
        {
          type: 5,
          timestamp: 1_700_000_010.5,
          data: { tag: 'performanceSpan' },
        },
        { type: 3, timestamp: 1_700_000_011_000 },
      ],
    ]);
    expect(events.map((e) => [e.type, e.timestamp])).toEqual([
      [4, 1_700_000_010_000],
      [5, 1_700_000_010_500],
      [3, 1_700_000_011_000],
    ]);
  });

  it('orders every segment by time and drops what is not an event', () => {
    const events = mergeSegments([
      [{ type: 3, timestamp: 1_700_000_030_000 }],
      [
        { type: 4, timestamp: 1_700_000_010_000 },
        { type: 2, timestamp: 1_700_000_011_000 },
        'garbage',
        { type: 3 },
      ],
    ]);
    expect(events.map((e) => e.timestamp)).toEqual([
      1_700_000_010_000, 1_700_000_011_000, 1_700_000_030_000,
    ]);
    expect(canReplay(events)).toBe(true);
    expect(canReplay(mergeSegments([[{ type: 3, timestamp: 1 }]]))).toBe(false);
  });
});

describe('videoSegments', () => {
  it('lists the segments with a video, in order, with their address', () => {
    const replay = {
      id: 'abc',
      segments: [
        { segment_id: 2, video_size: 10 },
        { segment_id: 0, video_size: 12 },
        { segment_id: 1, video_size: null },
      ],
    };
    expect(videoSegments(7, replay)).toEqual([
      { segmentId: 0, url: '/api/projects/7/replays/abc/segments/0/video' },
      { segmentId: 2, url: '/api/projects/7/replays/abc/segments/2/video' },
    ]);
  });

  it('is empty for a web replay', () => {
    expect(
      videoSegments(7, {
        id: 'abc',
        segments: [{ segment_id: 0, video_size: null }],
      }),
    ).toEqual([]);
  });
});
