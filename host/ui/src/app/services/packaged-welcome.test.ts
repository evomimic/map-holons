import html from '../../../../crates/welcome/public/welcome.html?raw';
import script from '../../../../crates/welcome/public/welcome.js?raw';
import { afterEach, describe, expect, it, vi } from 'vitest';

async function start(invoke: ReturnType<typeof vi.fn>) {
  document.documentElement.innerHTML = html;
  Object.assign(window, { __TAURI__: { core: { invoke } } });
  // Run the shipped page script, including its event handler and polling.
  const refresh = new Function(script + "\nreturn refresh;")();
  await Promise.resolve();
  await Promise.resolve();
  return refresh as () => Promise<void>;
}

afterEach(() => {
  vi.useRealTimers();
  delete (window as unknown as Record<string, unknown>).__TAURI__;
});

describe('packaged Welcome', () => {
  it('auto-advances only during confirmed new-Space preparation, every 15 seconds, and stops at the last card', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'initializing', preparing_new_space: false });
    await start(invoke);
    const dots = [...document.querySelectorAll<HTMLButtonElement>('#story-dots button')];
    await vi.advanceTimersByTimeAsync(30000);
    expect(dots[0].getAttribute('aria-current')).toBe('true');
    invoke.mockResolvedValue({ phase: 'provisioning', stage: 'loading-core-schema', preparing_new_space: true });
    await vi.advanceTimersByTimeAsync(1000);
    await vi.advanceTimersByTimeAsync(14999);
    expect(dots[0].getAttribute('aria-current')).toBe('true');
    await vi.advanceTimersByTimeAsync(1);
    expect(dots[1].getAttribute('aria-current')).toBe('true');
    await vi.advanceTimersByTimeAsync(15000);
    expect(dots[2].getAttribute('aria-current')).toBe('true');
    await vi.advanceTimersByTimeAsync(15000);
    expect(dots[3].getAttribute('aria-current')).toBe('true');
    await vi.advanceTimersByTimeAsync(60000);
    expect(dots[3].getAttribute('aria-current')).toBe('true');
  });

  it.each(['dot', 'keyboard', 'wheel', 'touch', 'focus', 'pointer'])('permanently stops auto-advance after the first manual %s interaction', async interaction => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'provisioning', preparing_new_space: true });
    await start(invoke);
    await vi.advanceTimersByTimeAsync(14000);
    const pages = document.getElementById('story-pages')!;
    const dots = [...document.querySelectorAll<HTMLButtonElement>('#story-dots button')];
    let selected = 0;
    if (interaction === 'dot') { dots[2].click(); selected = 2; }
    if (interaction === 'keyboard') { pages.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })); selected = 1; }
    if (interaction === 'wheel') { document.body.dispatchEvent(new WheelEvent('wheel', { deltaX: 100, bubbles: true, cancelable: true })); selected = 1; }
    if (interaction === 'touch') {
      const event = new Event('touchstart', { bubbles: true });
      Object.defineProperty(event, 'touches', { value: [{ clientX: 100, clientY: 50 }] });
      pages.dispatchEvent(event);
    }
    if (interaction === 'focus') dots[0].focus();
    if (interaction === 'pointer') pages.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    await vi.advanceTimersByTimeAsync(60000);
    expect(dots[selected].getAttribute('aria-current')).toBe('true');
    // Repeated lifecycle renders and even temporary disappearance cannot rearm it.
    invoke.mockResolvedValue({ phase: 'checking-space', preparing_new_space: false });
    await vi.advanceTimersByTimeAsync(1000);
    invoke.mockResolvedValue({ phase: 'checking-space', preparing_new_space: true });
    await vi.advanceTimersByTimeAsync(31000);
    expect(dots[selected].getAttribute('aria-current')).toBe('true');
  });

  it.each([
    { phase: 'foundation-present', },
    { phase: 'association-present', navigator_available: true },
    { phase: 'blocked', incompatibility: 'Incompatible environment' },
  ])('cancels pending auto-advance when startup leaves preparation: $phase', async outcome => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'provisioning', preparing_new_space: true });
    await start(invoke);
    await vi.advanceTimersByTimeAsync(14000);
    invoke.mockResolvedValue(outcome);
    await vi.advanceTimersByTimeAsync(1000);
    const selected = document.querySelector('#story-dots [aria-current]');
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(true);
    await vi.advanceTimersByTimeAsync(60000);
    expect(vi.getTimerCount()).toBe(0);
    expect(document.querySelector('#story-dots [aria-current]')).toBe(selected);
  });

  it('keeps the reader’s selected message while startup advances and the saved association becomes ready', async () => {
    vi.useFakeTimers();
    const preparing = { phase: 'provisioning', stage: 'loading-core-schema', preparing_new_space: true, };
    const invoke = vi.fn().mockResolvedValue(preparing);
    await start(invoke);
    const dots = [...document.querySelectorAll<HTMLButtonElement>('#story-dots button')];
    dots[2].click();
    expect(dots[2].getAttribute('aria-current')).toBe('true');
    expect(document.getElementById('story-privacy')?.getAttribute('aria-hidden')).toBe('false');
    const usualWay = document.getElementById('usual-way') as HTMLElement;
    expect(usualWay.querySelector('input, button')).toBeNull();
    expect(document.getElementById('preparation-progress')?.hasAttribute('aria-valuenow')).toBe(false);
    invoke.mockResolvedValue({ ...preparing, phase: 'checking-space', stage: 'verifying-space-definitions' });
    await vi.advanceTimersByTimeAsync(30000);
    expect(dots[2].getAttribute('aria-current')).toBe('true');
    expect(document.getElementById('activity-message')?.textContent).toBe('Verifying packaged definitions');
    expect(document.getElementById('activity-elapsed')?.textContent).toContain('Total: 0:30');
    invoke.mockResolvedValue({ phase: 'association-present', preparing_new_space: true, navigator_available: true });
    await vi.advanceTimersByTimeAsync(1000);
    expect(document.body.dataset.view).toBe('ready');
    expect(document.querySelector('form, input')).toBeNull();
    expect(document.getElementById('constitute')).toBeNull();
    expect(dots[2].getAttribute('aria-current')).toBe('true');
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
    expect(invoke.mock.calls.every(call => call[0] === 'welcome_status')).toBe(true);
  });

  it('limits a momentum wheel gesture to one page and allows the next gesture after it settles', async () => {
    vi.useFakeTimers();
    await start(vi.fn().mockResolvedValue({ phase: 'provisioning', preparing_new_space: true }));
    const pages = document.getElementById('story-pages')!;
    const dots = [...document.querySelectorAll<HTMLButtonElement>('#story-dots button')];
    const wheel = (deltaX: number, deltaY = 0) => pages.dispatchEvent(new WheelEvent('wheel', { deltaX, deltaY, bubbles: true, cancelable: true }));
    for (let index = 0; index < 10; index++) { wheel(150); await vi.advanceTimersByTimeAsync(30); }
    expect(dots[1].getAttribute('aria-current')).toBe('true');
    expect((document.getElementById('story-invitation') as HTMLElement).hidden).toBe(false);
    expect((document.getElementById('story-own') as HTMLElement).hidden).toBe(true);
    await vi.advanceTimersByTimeAsync(250);
    wheel(600); expect(dots[2].getAttribute('aria-current')).toBe('true');
    await vi.advanceTimersByTimeAsync(250);
    wheel(-600); expect(dots[1].getAttribute('aria-current')).toBe('true');
    expect(wheel(0, 200)).toBe(true); // Ordinary vertical scrolling remains available.
  });

  it('pages from the message, dots, or background without moving keyboard focus or clicking', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'provisioning', preparing_new_space: true });
    await start(invoke);
    const dots = [...document.querySelectorAll<HTMLButtonElement>('#story-dots button')];
    const focus = document.activeElement;
    const wheel = (target: Element) => target.dispatchEvent(new WheelEvent('wheel', { deltaX: 100, bubbles: true, cancelable: true }));
    wheel(document.body);
    expect(dots[1].getAttribute('aria-current')).toBe('true');
    await vi.advanceTimersByTimeAsync(250);
    wheel(document.getElementById('story-dots')!);
    expect(dots[2].getAttribute('aria-current')).toBe('true');
    await vi.advanceTimersByTimeAsync(250);
    wheel(document.getElementById('story-privacy')!.querySelector('h2')!);
    expect(dots[3].getAttribute('aria-current')).toBe('true');
    expect(document.activeElement).toBe(focus);
    invoke.mockResolvedValue({ phase: 'association-present', navigator_available: true });
    await vi.advanceTimersByTimeAsync(1000);
    document.body.dispatchEvent(new WheelEvent('wheel', { deltaX: -100, bubbles: true, cancelable: true }));
    expect(dots[3].getAttribute('aria-current')).toBe('true');
  });

  it('accepts a fresh swipe after decaying momentum without a click or a fully idle wheel stream', async () => {
    vi.useFakeTimers();
    await start(vi.fn().mockResolvedValue({ phase: 'provisioning', preparing_new_space: true }));
    const pages = document.getElementById('story-pages')!;
    const dots = [...document.querySelectorAll<HTMLButtonElement>('#story-dots button')];
    const wheel = (deltaX: number) => pages.dispatchEvent(new WheelEvent('wheel', { deltaX, bubbles: true, cancelable: true }));
    for (const delta of [100, 70, 35, 10, 2]) { wheel(delta); await vi.advanceTimersByTimeAsync(25); }
    expect(dots[1].getAttribute('aria-current')).toBe('true');
    wheel(100);
    expect(dots[2].getAttribute('aria-current')).toBe('true');
    for (const delta of [75, 40, 10, 2]) { await vi.advanceTimersByTimeAsync(25); wheel(delta); }
    expect(dots[2].getAttribute('aria-current')).toBe('true');
  });

  it('supports dots, keyboard and one-page touch swipes without invoking startup actions', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'provisioning', preparing_new_space: true });
    await start(invoke);
    const pages = document.getElementById('story-pages')!;
    const dots = [...document.querySelectorAll<HTMLButtonElement>('#story-dots button')];
    const key = (value: string) => pages.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true }));
    dots[1].focus(); dots[1].click();
    dots[1].dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    expect(document.activeElement).toBe(dots[2]);
    key('End'); expect(dots[3].getAttribute('aria-current')).toBe('true');
    key('ArrowRight'); expect(dots[3].getAttribute('aria-current')).toBe('true');
    key('Home'); expect(dots[0].getAttribute('aria-current')).toBe('true');
    key('ArrowLeft'); expect(dots[0].getAttribute('aria-current')).toBe('true');
    const touch = (type: string, x: number, y: number) => {
      const event = new Event(type, { bubbles: true });
      Object.defineProperty(event, type === 'touchstart' ? 'touches' : 'changedTouches', { value: [{ clientX: x, clientY: y }] });
      pages.dispatchEvent(event);
    };
    touch('touchstart', 600, 50); touch('touchend', 0, 50);
    expect(dots[1].getAttribute('aria-current')).toBe('true');
    touch('touchstart', 0, 50); touch('touchend', 600, 50);
    expect(dots[0].getAttribute('aria-current')).toBe('true');
    touch('touchstart', 50, 600); touch('touchend', 50, 0);
    expect(dots[0].getAttribute('aria-current')).toBe('true');
    expect(invoke.mock.calls).toEqual([['welcome_status']]);
  });

  it.each([
    { phase: 'foundation-present', },
    { phase: 'association-present', navigator_available: true },
  ])('removes the informational pages and dots from setup and returning-user layouts: $phase', async lifecycle => {
    vi.useFakeTimers();
    await start(vi.fn().mockResolvedValue(lifecycle));
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(true);
  });

  it('keeps failures visible independently of the selected informational card', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'provisioning', preparing_new_space: true });
    await start(invoke);
    const dot = document.querySelectorAll<HTMLButtonElement>('#story-dots button')[3];
    dot.click();
    invoke.mockResolvedValue({ phase: 'blocked', incompatibility: 'Older environment', new_environment_available: true });
    await vi.advanceTimersByTimeAsync(1000);
    expect(dot.getAttribute('aria-current')).toBe('true');
    expect((document.getElementById('attention') as HTMLElement).hidden).toBe(false);
    expect(document.getElementById('recovery-message')?.textContent).toContain('cannot open this environment');
    expect((document.getElementById('new-environment') as HTMLButtonElement).hidden).toBe(false);
    document.querySelectorAll<HTMLButtonElement>('#story-dots button')[0].click();
    expect(document.body.dataset.view).toBe('recovery');
    expect((document.getElementById('attention') as HTMLElement).hidden).toBe(false);
  });

  it('keeps discovery static and never offers the new-Space carousel to a returning user', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValueOnce({ phase: 'checking-space', stage: 'verifying-space-definitions', preparing_new_space: false })
      .mockResolvedValueOnce({ phase: 'association-present', navigator_available: true, });
    await start(invoke);
    expect(document.body.dataset.view).toBe('discovery');
    expect((document.getElementById('discovery-story') as HTMLElement).hidden).toBe(false);
    expect(document.getElementById('discovery-story')?.textContent).toContain('A space');
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(true);
    await vi.advanceTimersByTimeAsync(1000);
    expect(document.body.dataset.view).toBe('returning');
    expect((document.getElementById('discovery-story') as HTMLElement).hidden).toBe(true);
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(true);
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['welcome_status']]);
  });

  it('offers the carousel only after explicit confirmation that a new Space is being prepared', async () => {
    vi.useFakeTimers();
    let resolveStatus!: (status: object) => void;
    const invoke = vi.fn().mockImplementationOnce(() => new Promise(resolve => { resolveStatus = resolve; }));
    await start(invoke);
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(true);
    expect((document.getElementById('discovery-story') as HTMLElement).hidden).toBe(false);
    invoke.mockResolvedValue({ phase: 'provisioning', preparing_new_space: true });
    resolveStatus({ phase: 'provisioning', preparing_new_space: false });
    await vi.advanceTimersByTimeAsync(0);
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(true);
    await vi.advanceTimersByTimeAsync(1000);
    expect((document.getElementById('welcome-story') as HTMLElement).hidden).toBe(false);
    expect((document.getElementById('discovery-story') as HTMLElement).hidden).toBe(true);
  });

  it('shows readiness directly after fast native preparation, without a name form', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'association-present', preparing_new_space: true, navigator_available: true });
    await start(invoke);
    expect(document.body.dataset.view).toBe('ready');
    expect(document.querySelector('form, input')).toBeNull();
    expect(document.body.textContent).not.toContain('Make this space mine');
    expect(invoke.mock.calls).toEqual([['welcome_status']]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each(['foundation-present', 'blocked'])('never offers entry or initiates constitution for unverified %s evidence', async phase => {
    const invoke = vi.fn().mockResolvedValue({ phase, message: 'Retained for remediation.' });
    await start(invoke);
    expect((document.getElementById('open-navigator') as HTMLButtonElement).hidden).toBe(true);
    expect(document.querySelector('form, input')).toBeNull();
    document.getElementById('open-navigator')?.dispatchEvent(new MouseEvent('click'));
    expect(invoke.mock.calls).toEqual([['welcome_status']]);
  });

  it('explains incompatibility and creates a separate environment only after an explicit click', async () => {
    let complete!: () => void;
    const invoke = vi.fn().mockResolvedValueOnce({ phase: 'blocked', stage: 'failed',
      new_environment_available: true, incompatibility: 'Persisted DNA differs from packaged DNA', message: 'Blocked.' })
      .mockImplementationOnce(() => new Promise<void>(resolve => { complete = resolve; }));
    await start(invoke);
    const create = document.getElementById('new-environment') as HTMLButtonElement;
    expect(create.hidden).toBe(false);
    expect(document.getElementById('constitute')).toBeNull();
    expect(document.getElementById('status')?.textContent).toContain('Persisted DNA differs');
    expect(document.getElementById('status')?.textContent).toContain('preserved');
    expect(invoke.mock.calls).toEqual([['welcome_status']]);
    create.click();
    create.dispatchEvent(new MouseEvent('click'));
    expect(create.disabled).toBe(true);
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['create_new_environment']]);
    complete();
  });

  it('does not offer a new environment for an ordinary startup failure', async () => {
    const invoke = vi.fn().mockResolvedValueOnce({ phase: 'blocked', stage: 'failed', message: 'Storage could not open.' });
    await start(invoke);
    expect((document.getElementById('new-environment') as HTMLButtonElement).hidden).toBe(true);
    document.getElementById('new-environment')?.dispatchEvent(new MouseEvent('click'));
    expect(invoke.mock.calls).toEqual([['welcome_status']]);
  });

  it('waits for an explicit choice before launching the existing Space', async () => {
    let finish!: () => void;
    const invoke = vi.fn().mockResolvedValueOnce({ phase: 'association-present', navigator_available: true,
      new_environment_available: true, message: 'Choose how to continue.' })
      .mockImplementationOnce(() => new Promise<void>(resolve => { finish = resolve; }));
    await start(invoke);
    const launch = document.getElementById('open-navigator') as HTMLButtonElement;
    const reset = document.getElementById('new-environment') as HTMLButtonElement;
    expect(launch.hidden).toBe(false);
    expect(launch.textContent).toContain('Enter my space');
    expect(reset.hidden).toBe(false);
    expect(reset.textContent).toBe('Reset and restart my Space');
    expect(document.getElementById('reset-description')?.textContent).toContain('kept');
    expect(invoke.mock.calls).toEqual([['welcome_status']]);
    launch.click();
    launch.dispatchEvent(new MouseEvent('click'));
    reset.dispatchEvent(new MouseEvent('click'));
    expect(launch.disabled).toBe(true);
    expect(reset.disabled).toBe(true);
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['open_space_navigator']]);
    finish();
  });

  it('retries a failed handoff without repeating constitution', async () => {
    const invoke = vi.fn().mockResolvedValueOnce({ phase: 'association-present', navigator_available: true,
      new_environment_available: true, message: 'Open.' })
      .mockRejectedValueOnce('Navigator selection failed.').mockResolvedValueOnce(undefined);
    await start(invoke);
    const retry = document.getElementById('open-navigator') as HTMLButtonElement;
    retry.click();
    await vi.waitFor(() => expect(document.getElementById('status')?.textContent).toBe('Navigator selection failed.'));
    expect(retry.hidden).toBe(false);
    expect(retry.disabled).toBe(false);
    expect((document.getElementById('new-environment') as HTMLButtonElement).disabled).toBe(false);
    retry.click();
    await vi.waitFor(() => expect(invoke.mock.calls).toEqual([['welcome_status'], ['open_space_navigator'], ['open_space_navigator']]));
    expect(document.getElementById('constitute')).toBeNull();
  });

  it('resets and restarts a ready Space only on request and restores both choices on failure', async () => {
    let reject!: (error: string) => void;
    const invoke = vi.fn().mockResolvedValueOnce({ phase: 'association-present', navigator_available: true,
      new_environment_available: true, message: 'Open.' })
      .mockImplementationOnce(() => new Promise<void>((_, fail) => { reject = fail; }))
      .mockResolvedValue({ phase: 'association-present', navigator_available: true, new_environment_available: true });
    await start(invoke);
    const reset = document.getElementById('new-environment') as HTMLButtonElement;
    const launch = document.getElementById('open-navigator') as HTMLButtonElement;
    reset.click();
    reset.dispatchEvent(new MouseEvent('click'));
    launch.dispatchEvent(new MouseEvent('click'));
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['create_new_environment']]);
    expect(reset.disabled).toBe(true);
    expect(launch.disabled).toBe(true);
    expect(document.getElementById('activity-stage')?.textContent).toContain('Restarting');
    reject('Restart could not be requested.');
    await vi.waitFor(() => expect(document.getElementById('status')?.textContent).toBe('Restart could not be requested.'));
    expect(reset.disabled).toBe(false);
    expect(launch.disabled).toBe(false);
    expect((document.getElementById('activity') as HTMLElement).hidden).toBe(true);
  });

  it('resets a usable Space in this page, polls the replacement backend, then waits for Enter', async () => {
    vi.useFakeTimers();
    let resetting = false;
    let ready = false;
    const invoke = vi.fn(async command => {
      if (command === 'create_new_environment') { resetting = true; return; }
      if (command === 'welcome_status') return !resetting
        ? { phase: 'association-present', navigator_available: true, new_environment_available: true }
        : ready ? { phase: 'association-present', preparing_new_space: true, navigator_available: true }
        : { phase: 'provisioning', preparing_new_space: true, navigator_available: false };
    });
    await start(invoke);
    const page = document.documentElement;
    const enter = document.getElementById('open-navigator') as HTMLButtonElement;
    document.getElementById('new-environment')!.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(document.documentElement).toBe(page);
    expect(document.body.dataset.view).toBe('preparing');
    expect(enter.hidden).toBe(true);
    enter.dispatchEvent(new MouseEvent('click'));
    expect(invoke.mock.calls.filter(call => call[0] === 'open_space_navigator')).toHaveLength(0);
    ready = true;
    await vi.advanceTimersByTimeAsync(1000);
    expect(document.body.dataset.view).toBe('ready');
    expect(enter.hidden).toBe(false);
    expect(invoke.mock.calls.filter(call => call[0] === 'create_new_environment')).toHaveLength(1);
    enter.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(invoke.mock.calls.at(-1)).toEqual(['open_space_navigator']);
  });

  it('ignores an old backend status response arriving after reset starts', async () => {
    vi.useFakeTimers();
    let late!: (value: object) => void;
    const acquired = { phase: 'association-present', navigator_available: true, new_environment_available: true };
    const invoke = vi.fn().mockResolvedValueOnce(acquired)
      .mockImplementationOnce(() => new Promise(resolve => { late = resolve; }))
      .mockResolvedValueOnce(undefined)
      .mockResolvedValue({ phase: 'provisioning', preparing_new_space: true, navigator_available: false });
    const refresh = await start(invoke);
    const pendingOldStatus = refresh();
    document.getElementById('new-environment')!.click();
    await vi.advanceTimersByTimeAsync(0);
    late(acquired);
    await pendingOldStatus;
    expect(document.body.dataset.view).toBe('preparing');
    expect((document.getElementById('open-navigator') as HTMLButtonElement).hidden).toBe(true);
    expect(invoke.mock.calls.filter(call => call[0] === 'create_new_environment')).toHaveLength(1);
  });

  it('retains the page and blocks entry when replacement startup fails after acknowledgement', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValueOnce({ phase: 'association-present', navigator_available: true, new_environment_available: true })
      .mockResolvedValueOnce(undefined).mockResolvedValueOnce({ phase: 'blocked', stage: 'failed', failure: 'New backend could not open.', navigator_available: false });
    await start(invoke);
    document.getElementById('new-environment')!.click();
    await vi.advanceTimersByTimeAsync(10000);
    expect(document.body.dataset.view).toBe('problem');
    expect(document.getElementById('status')!.textContent).toBe('New backend could not open.');
    expect((document.getElementById('open-navigator') as HTMLButtonElement).hidden).toBe(true);
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['create_new_environment'], ['welcome_status']]);
  });

  it('polls native preparation until saved readiness and waits for explicit Enter', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'checking-space', preparing_new_space: true });
    await start(invoke);
    expect((document.getElementById('open-navigator') as HTMLButtonElement).hidden).toBe(true);
    await vi.advanceTimersByTimeAsync(2000);
    expect(invoke.mock.calls.every(call => call[0] === 'welcome_status')).toBe(true);
    invoke.mockResolvedValue({ phase: 'association-present', preparing_new_space: true, navigator_available: true });
    await vi.advanceTimersByTimeAsync(1000);
    expect(document.body.dataset.view).toBe('ready');
    expect((document.getElementById('open-navigator') as HTMLButtonElement).hidden).toBe(false);
    expect(invoke.mock.calls.every(call => call[0] === 'welcome_status')).toBe(true);
    document.getElementById('open-navigator')?.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(invoke.mock.calls.at(-1)).toEqual(['open_space_navigator']);
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each(['Rejected', 'Unknown outcome', 'Ambiguous association', 'Retained transaction'])('leaves %s setup blocked without retry or recreation', async reason => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'blocked', message: reason });
    await start(invoke);
    await vi.advanceTimersByTimeAsync(10000);
    expect(document.getElementById('status')?.textContent).toBe(reason);
    expect(document.querySelector('form, input')).toBeNull();
    expect((document.getElementById('open-navigator') as HTMLButtonElement).hidden).toBe(true);
    expect(invoke.mock.calls).toEqual([['welcome_status']]);
  });

  it('shows live elapsed time and actual startup stages until readiness', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockResolvedValue({ phase: 'provisioning', stage: 'loading-core-schema', message: 'Preparing your space.' });
    await start(invoke);
    const activity = document.getElementById('activity') as HTMLDivElement;
    const details = document.getElementById('startup-details') as HTMLDetailsElement;
    const elapsed = document.getElementById('activity-elapsed')!;
    expect(details.open).toBe(false);
    expect(elapsed.closest('details, [hidden]')).toBeNull();
    expect(activity.hidden).toBe(false);
    expect(document.getElementById('activity-stage')?.textContent).toBe('Loading the foundation');
    await vi.advanceTimersByTimeAsync(3000);
    expect(document.getElementById('activity-elapsed')?.textContent).toBe('This step: 0:03 · Total: 0:03');
    invoke.mockResolvedValueOnce({ phase: 'checking-space', stage: 'verifying-space-definitions', message: 'Checking your space.' })
      .mockResolvedValueOnce({ phase: 'association-present', message: 'Your personal space is open.' });
    await vi.advanceTimersByTimeAsync(1000);
    expect(document.getElementById('activity-stage')?.textContent).toBe('Verifying packaged definitions');
    expect(document.getElementById('activity-elapsed')?.textContent).toBe('This step: 0:00 · Total: 0:04');
    await vi.advanceTimersByTimeAsync(1000);
    expect(activity.hidden).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('follows backend startup progress while without a constitution action', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn()
      .mockResolvedValueOnce({ phase: 'provisioning', message: 'Preparing your space.' })
      .mockResolvedValueOnce({ phase: 'foundation-present', message: 'Foundation present; personal setup unavailable.' });
    await start(invoke);
    expect(document.getElementById('status')?.textContent).toBe('Preparing your space.');
    expect(document.getElementById('constitute')).toBeNull();
    await vi.advanceTimersByTimeAsync(1000);
    expect(document.getElementById('status')?.textContent).toBe('Foundation present; personal setup unavailable.');
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['welcome_status']]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('does not offer constitution when a sovereign association is already recorded', async () => {
    await start(vi.fn().mockResolvedValue({ phase: 'association-present', message: 'Authorized reopening unavailable.' }));
    expect(document.getElementById('constitute')).toBeNull();
    expect(document.querySelector('h1')?.textContent).toBe('Welcome\nback to MAP.');
  });

  it('fails closed on status failure and renders backend text without executing it', async () => {
    await start(vi.fn().mockRejectedValue(new Error('disconnected')));
    expect(document.getElementById('constitute')).toBeNull();
    expect(document.getElementById('status')?.textContent).toContain('could not verify');
    await start(vi.fn().mockResolvedValue({ phase: 'blocked', message: '<img src=x onerror=alert(1)>' }));
    expect(document.getElementById('status')?.querySelector('img')).toBeNull();
    expect(document.getElementById('status')?.textContent).toBe('<img src=x onerror=alert(1)>');
  });
});


describe('saved environment management', () => {
  const ready = { phase: 'association-present', navigator_available: true, new_environment_available: true,
    environment_management_available: true, environment_change_available: true, message: 'Choose how to continue.' };
  const active = { id: 'environment-current', active: true, created_seconds: 1795210000, size_bytes: 2048 };
  const old = { id: 'local-constitution', active: false, created_seconds: 1795200000, size_bytes: 4096 };
  async function open(invoke: ReturnType<typeof vi.fn>) {
    await start(invoke);
    const panel = document.getElementById('saved-environments') as HTMLDetailsElement;
    expect(panel.hidden).toBe(false);
    panel.open = true; panel.dispatchEvent(new Event('toggle'));
    await vi.waitFor(() => expect(document.querySelectorAll('.saved-environment')).toHaveLength(2));
  }
  it('inventories environments without switching and protects the active entry', async () => {
    const invoke = vi.fn().mockResolvedValueOnce(ready).mockResolvedValueOnce([active, old]);
    await open(invoke);
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['saved_environments']]);
    const current = document.querySelector('[data-environment-id="environment-current"]')!;
    expect(current.textContent).toContain('Active');
    expect(current.textContent).toContain('2 KB');
    expect(current.querySelector('button')).toBeNull();
    expect(document.getElementById('environment-list')?.textContent).toContain('Original environment');
  });
  it('keeps inventory readable but disables changes for an uncertain backend', async () => {
    const invoke = vi.fn().mockResolvedValueOnce({ ...ready, phase: 'blocked', stage: 'failed',
      navigator_available: false, new_environment_available: false, environment_change_available: false,
      failure: 'Restart MAP before changing environments.' }).mockResolvedValueOnce([active, old]);
    await open(invoke);
    const controls = [...document.querySelectorAll<HTMLButtonElement>('#environment-list button')];
    expect(controls.every(button => button.disabled)).toBe(true);
    controls.forEach(button => button.dispatchEvent(new MouseEvent('click')));
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['saved_environments']]);
    expect(document.getElementById('status')!.textContent).toBe('Restart MAP before changing environments.');
  });

  it('reactivates only on request, sends only the environment ID and suppresses overlapping actions', async () => {
    const invoke = vi.fn().mockResolvedValueOnce(ready).mockResolvedValueOnce([active, old]).mockResolvedValueOnce(undefined).mockResolvedValue({ phase: 'checking-space', navigator_available: false });
    await open(invoke);
    const activate = [...document.querySelectorAll<HTMLButtonElement>('#environment-list button')].find(b => b.textContent === 'Reactivate and restart')!;
    activate.click(); activate.dispatchEvent(new MouseEvent('click'));
    document.getElementById('open-navigator')?.dispatchEvent(new MouseEvent('click'));
    await Promise.resolve();
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['saved_environments'], ['activate_saved_environment', { id: old.id }], ['welcome_status']]);
    expect((document.getElementById('open-navigator') as HTMLButtonElement).disabled).toBe(true);
  });
  it('confirms recoverable cleanup and refreshes the list without touching the active environment', async () => {
    const invoke = vi.fn().mockResolvedValueOnce(ready).mockResolvedValueOnce([active, old])
      .mockResolvedValueOnce(undefined).mockResolvedValueOnce([active]);
    await open(invoke);
    const trash = [...document.querySelectorAll<HTMLButtonElement>('#environment-list button')].find(b => b.textContent === 'Move to Trash')!;
    trash.click();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(document.querySelector('.saved-environment[data-confirming]')?.textContent).toContain('Recoverable');
    const confirm = [...document.querySelectorAll<HTMLButtonElement>('#environment-list button')].find(b => b.textContent === 'Confirm move to Trash')!;
    confirm.click(); confirm.dispatchEvent(new MouseEvent('click'));
    await vi.waitFor(() => expect(document.querySelectorAll('.saved-environment')).toHaveLength(1));
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['saved_environments'], ['trash_saved_environment', { id: old.id }], ['saved_environments']]);
  });  it('replaces the selected environment action row for confirmation and restores it on cancel', async () => {
    vi.useFakeTimers();
    const invoke = vi.fn().mockImplementation(async command => command === 'welcome_status'
      ? { phase: 'association-present', navigator_available: true, environment_management_available: true, environment_change_available: true }
      : [{ id: 'first', active: false, size_bytes: 100 }, { id: 'second', active: false, size_bytes: 200 }]);
    await start(invoke);
    document.getElementById('refresh-environments')!.click();
    await vi.advanceTimersByTimeAsync(0);
    const cards = [...document.querySelectorAll<HTMLElement>('.saved-environment')];
    const first = cards[0], second = cards[1];
    const originalActions = first.querySelector('.environment-actions')!;
    const trash = [...originalActions.querySelectorAll('button')].find(button => button.textContent === 'Move to Trash')!;
    const secondContent = second.innerHTML;
    const originalInfo = first.querySelector('p')!.textContent;
    const childCount = first.children.length;
    trash.click();
    const confirmation = first.querySelector('.environment-confirmation')!;
    expect(confirmation.parentElement).toBe(first);
    expect(originalActions.isConnected).toBe(false);
    expect(first.children.length).toBe(childCount);
    expect(second.innerHTML).toBe(secondContent);
    expect(second.querySelector('.environment-confirmation')).toBeNull();
    expect(document.activeElement?.textContent).toBe('Confirm move to Trash');
    [...confirmation.querySelectorAll('button')].find(button => button.textContent === 'Cancel')!.click();
    expect(first.querySelector('.environment-actions')).toBe(originalActions);
    expect(first.querySelector('p')!.textContent).toBe(originalInfo);
    expect(first.dataset.confirming).toBeUndefined();
    expect(document.activeElement).toBe(trash);
    expect(invoke.mock.calls).toEqual([['welcome_status'], ['saved_environments']]);
  });


});
