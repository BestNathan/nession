import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ConnectionRace } from '../../ConnectionRace';

function pendingCandidate() {
  let accept!: (value: string) => void;
  let reject!: (reason?: unknown) => void;
  const result = new Promise<string>((resolve, fail) => {
    accept = resolve;
    reject = fail;
  });
  return { result, accept, reject, cancel: vi.fn() };
}

function setup(urls = ['a', 'b', 'c']) {
  const attempts = new Map<string, ReturnType<typeof pendingCandidate>>();
  const prepare = vi.fn((url: string) => {
    const attempt = pendingCandidate();
    attempts.set(url, attempt);
    return attempt;
  });
  const finish = vi.fn();
  const race = new ConnectionRace({
    candidates: () => urls,
    prepare,
    finish,
    deadline: performance.now() + 8000,
  });
  return { attempts, prepare, finish, race, urls };
}

describe('ConnectionRace', () => {
  beforeEach(() => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] }));
  afterEach(() => vi.useRealTimers());

  it('starts a healthy third route within 500 ms and settles black-holed losers once', async () => {
    const { attempts, prepare, finish, race } = setup();
    race.start();
    expect(prepare.mock.calls).toEqual([['a']]);
    await vi.advanceTimersByTimeAsync(249);
    expect(prepare.mock.calls).toEqual([['a']]);
    await vi.advanceTimersByTimeAsync(1);
    expect(prepare.mock.calls).toEqual([['a'], ['b']]);
    await vi.advanceTimersByTimeAsync(250);
    expect(prepare.mock.calls).toEqual([['a'], ['b'], ['c']]);
    await vi.advanceTimersByTimeAsync(150);
    attempts.get('c')!.accept('prepared-c');
    await vi.advanceTimersByTimeAsync(0);

    expect(finish).toHaveBeenCalledExactlyOnceWith({ type: 'ready', url: 'c', value: 'prepared-c' });
    expect(attempts.get('a')!.cancel).toHaveBeenCalledTimes(1);
    expect(attempts.get('b')!.cancel).toHaveBeenCalledTimes(1);
    expect(attempts.get('c')!.cancel).not.toHaveBeenCalled();
    attempts.get('a')!.accept('late-a');
    race.cancel();
    await vi.advanceTimersByTimeAsync(8000);
    expect(finish).toHaveBeenCalledTimes(1);
  });

  it('re-ranks standby after early failure, immediately retires removed candidates, and respects the deadline', async () => {
    const { attempts, prepare, finish, race, urls } = setup();
    race.start();
    urls.splice(0, 3, 'c', 'b', 'a');
    attempts.get('a')!.reject(new Error('transport'));
    await vi.advanceTimersByTimeAsync(0);
    expect(prepare.mock.calls).toEqual([['a'], ['c']]);

    urls.splice(0, 3, 'b');
    race.update();
    expect(attempts.get('c')!.cancel).toHaveBeenCalledTimes(1);
    expect(prepare.mock.calls).toEqual([['a'], ['c'], ['b']]);
    await vi.advanceTimersByTimeAsync(8000);

    expect(finish).toHaveBeenCalledExactlyOnceWith({ type: 'timeout' });
    expect(attempts.get('b')!.cancel).toHaveBeenCalledTimes(1);
  });

  it('limits preparation globally and gives waiting races the released capacity', async () => {
    const races = Array.from({ length: 3 }, () => setup(['a', 'b', 'c', 'd']));
    try {
      for (const { race } of races) { race.start(); }
      await vi.advanceTimersByTimeAsync(750);
      expect(races.map(({ prepare }) => prepare.mock.calls.length)).toEqual([3, 3, 2]);
      races[0].race.cancel();
      await vi.advanceTimersByTimeAsync(0);
      expect(races[2].prepare).toHaveBeenCalledTimes(3);
    } finally {
      for (const { race } of races) { race.cancel(); }
    }
  });
});
