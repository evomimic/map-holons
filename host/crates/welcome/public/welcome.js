'use strict';
const status = document.getElementById('status');
const newEnvironmentButton = document.getElementById('new-environment');
let creatingEnvironment = false;
let environmentBusy = false;
let environmentChangesAvailable = false;
let environmentListLoaded = false;
const environmentPanel = document.getElementById('saved-environments');
const environmentList = document.getElementById('environment-list');
const environmentStatus = document.getElementById('environment-status');
const environmentRefresh = document.getElementById('refresh-environments');
const heading = document.getElementById('state-heading');
const navigatorButton = document.getElementById('open-navigator');
const activityMessage = document.getElementById('activity-message');
const preparationProgress = document.getElementById('preparation-progress');
const attention = document.getElementById('attention');
const recoveryMessage = document.getElementById('recovery-message');
const spaceOptions = document.getElementById('space-options');
const startupDetails = document.getElementById('startup-details');
let lastStatus = null;
let statusGeneration = 0;
let statusRefreshTimer = null;
let localFailure = false;
let openingNavigator = false;
let navigatorAvailable = false;
const introduction = document.getElementById('state-introduction');
const activity = document.getElementById('activity');
const activityStage = document.getElementById('activity-stage');
const activityElapsed = document.getElementById('activity-elapsed');
let activityTimer = null;
let activityStarted = 0;
let activityStageStarted = 0;
let activityLabel = null;
const stageLabels = {
  'initializing-host': 'Starting MAP',
  'activating-holochain-app': 'Opening local storage',
  'opening-space': 'Opening your saved space',
  'preparing-core-schema': 'Preparing the foundation',
  'loading-core-schema': 'Loading the foundation',
  'verifying-core-schema': 'Verifying the foundation',
  'activating-base-packages': 'Preparing required packages',
  'loading-space-definitions': 'Loading required packages',
  'verifying-space-definitions': 'Verifying packaged definitions',
};
function elapsedSince(start) {
  const seconds = Math.max(0, Math.floor((Date.now() - start) / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}
function updateElapsed() {
  activityElapsed.textContent = `This step: ${elapsedSince(activityStageStarted)} · Total: ${elapsedSince(activityStarted)}`;
}
function showActivity(label) {
  if (activityTimer === null) {
    activityStarted = Date.now();
    activityLabel = null;
    activityTimer = window.setInterval(updateElapsed, 1000);
  }
  if (activityLabel !== label) {
    activityStageStarted = Date.now();
    activityLabel = label;
  }
  activity.hidden = false;
  activityStage.textContent = label;
  updateElapsed();
  renderStory();
}
function stopActivity() {
  if (activityTimer !== null) window.clearInterval(activityTimer);
  activityTimer = null;
  activity.hidden = true;
}
function text(element, value) {
  if (element.textContent !== value) element.textContent = value;
}
// Startup may advance the story until the reader takes control; polling never selects a card.
const storyPages = document.getElementById('story-pages');
const storyDots = [...document.querySelectorAll('#story-dots button')];
let selectedStory = 0;
let storyAutoTimer = null;
let storyManuallyControlled = false;
const storyReadingTime = 15000;
function stopStoryAutoAdvance(manual = false) {
  if (manual) storyManuallyControlled = true;
  if (storyAutoTimer !== null) window.clearTimeout(storyAutoTimer);
  storyAutoTimer = null;
}
function updateStoryAutoAdvance() {
  if (document.getElementById('welcome-story').hidden || storyManuallyControlled || selectedStory === storyDots.length - 1) {
    stopStoryAutoAdvance();
    return;
  }
  // Lifecycle polling must not restart the reading interval every second.
  if (storyAutoTimer !== null) return;
  storyAutoTimer = window.setTimeout(() => {
    storyAutoTimer = null;
    if (document.getElementById('welcome-story').hidden || storyManuallyControlled) return;
    markStory(selectedStory + 1);
    updateStoryAutoAdvance();
  }, storyReadingTime);
}
function markStory(index) {
  selectedStory = Math.max(0, Math.min(storyDots.length - 1, index));
  storyDots.forEach((dot, position) => {
    if (position === selectedStory) dot.setAttribute('aria-current', 'true');
    else dot.removeAttribute('aria-current');
    const page = document.getElementById(dot.getAttribute('aria-controls'));
    page.hidden = position !== selectedStory;
    page.inert = position !== selectedStory;
    page.setAttribute('aria-hidden', String(position !== selectedStory));
  });
}
function selectStory(index) {
  stopStoryAutoAdvance(true);
  markStory(index);
}
storyDots.forEach((dot, index) => dot.addEventListener('click', () => selectStory(index)));
const story = document.getElementById('welcome-story');
for (const event of ['pointerdown', 'focusin', 'wheel']) story.addEventListener(event, () => stopStoryAutoAdvance(true), { passive: true });
document.getElementById('welcome-story').addEventListener('keydown', event => {
  let next;
  if (event.key === 'ArrowLeft') next = selectedStory - 1;
  else if (event.key === 'ArrowRight') next = selectedStory + 1;
  else if (event.key === 'Home') next = 0;
  else if (event.key === 'End') next = storyDots.length - 1;
  else return;
  event.preventDefault();
  const dotFocused = storyDots.includes(document.activeElement);
  selectStory(next);
  if (dotFocused) storyDots[selectedStory].focus();
});
// Handle horizontal gestures across the Welcome surface, independent of focus
// or the current card's height. Leave vertical scrolling and detail panels native.
let wheelReset = null;
let wheelDistance = 0;
let wheelTurned = false;
let previousWheelDelta = 0;
document.body.addEventListener('wheel', event => {
  if (document.getElementById('welcome-story').hidden || event.ctrlKey
      || event.target.closest?.('input, textarea, select, [contenteditable], details')) return;
  const delta = event.shiftKey ? event.deltaY || event.deltaX : event.deltaX;
  if (!delta || (!event.shiftKey && Math.abs(event.deltaX) <= Math.abs(event.deltaY))) return;
  event.preventDefault();
  stopStoryAutoAdvance(true);
  const pixels = delta * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? storyPages.clientWidth || 400 : 1);
  // A fresh impulse after a small momentum tail starts the next swipe even
  // when the trackpad has not yet produced a fully idle interval.
  const freshImpulse = Math.abs(previousWheelDelta) <= 8 && Math.abs(pixels) >= 24;
  if (wheelTurned && (freshImpulse || Math.sign(pixels) !== Math.sign(wheelDistance))) {
    wheelTurned = false; wheelDistance = 0;
  }
  previousWheelDelta = pixels;
  window.clearTimeout(wheelReset);
  wheelReset = window.setTimeout(() => { wheelTurned = false; wheelDistance = 0; previousWheelDelta = 0; }, 220);
  if (wheelTurned) return;
  wheelDistance += pixels;
  if (Math.abs(wheelDistance) < 32) return;
  selectStory(selectedStory + Math.sign(wheelDistance));
  wheelTurned = true;
}, { passive: false });
let touchStart;
storyPages.addEventListener('touchstart', event => {
  stopStoryAutoAdvance(true);
  touchStart = event.touches.length === 1 ? { x: event.touches[0].clientX, y: event.touches[0].clientY } : undefined;
}, { passive: true });
storyPages.addEventListener('touchend', event => {
  const end = event.changedTouches[0];
  if (touchStart && end) {
    const dx = touchStart.x - end.clientX, dy = touchStart.y - end.clientY;
    if (Math.abs(dx) >= 40 && Math.abs(dx) > Math.abs(dy)) selectStory(selectedStory + Math.sign(dx));
  }
  touchStart = undefined;
}, { passive: true });
storyPages.addEventListener('touchcancel', () => { touchStart = undefined; }, { passive: true });
markStory(0);

// Readiness, actions and failures remain independent of the informational carousel.
function renderStory() {
  const result = lastStatus;
  let view = 'discovery';
  if (localFailure || result?.phase === 'blocked') view = result?.incompatibility && !localFailure ? 'recovery' : 'problem';
  else if (result?.phase === 'association-present') view = result.preparing_new_space ? 'ready' : 'returning';
  else if (result?.phase === 'foundation-present') view = 'problem';
  else if (result?.preparing_new_space === true) view = 'preparing';
  const states = {
    discovery: ['', '', 'Looking for your personal space…'],
    preparing: ['', '', 'Preparing your space…'],
    ready: ['You’re on\nthe MAP.', 'Your private space is ready, here on your devices, under your control.', ''],
    returning: ['Welcome\nback to MAP.', 'Your personal space is here, just as you left it.', ''],
    recovery: ['Your Space needs a compatible environment.', 'Your existing Space is preserved.', ''],
    problem: ['Your space needs attention.', 'MAP could not finish verifying or opening your space.', ''],
  };
  const [title, copy, progress] = states[view];
  document.body.dataset.view = view;
  document.getElementById('discovery-story').hidden = view !== 'discovery';
  document.getElementById('welcome-story').hidden = view !== 'preparing';
  updateStoryAutoAdvance();
  text(heading, title);
  heading.hidden = !title;
  text(introduction, copy);
  introduction.hidden = !copy;
  preparationProgress.hidden = view !== 'preparing';
  text(activityMessage, openingNavigator ? 'Entering your space…' : creatingEnvironment ? 'Preparing a fresh environment…' : activityLabel || progress);
  attention.hidden = !['recovery', 'problem'].includes(view);
  text(recoveryMessage, view === 'recovery'
    ? 'This version of MAP cannot open this environment. You can create a fresh environment or select another saved environment. Your previous environment and its data are kept.'
    : 'Your existing data has been retained. Review the setup details below for the next step.');
}
// Only the approved packaged page runs here. All text is rendered as text,
// and the backend never supplies credentials, target IDs or an execution permit.
function render(result) {
  const previousPhase = lastStatus?.phase;
  lastStatus = result;
  if (result.phase !== previousPhase && ['association-present', 'blocked'].includes(result.phase)) environmentListLoaded = false;
  localFailure = false;
  environmentPanel.hidden = result.environment_management_available !== true;
  environmentChangesAvailable = result.environment_change_available === true && !environmentPanel.hidden && ['foundation-present', 'association-present', 'blocked'].includes(result.phase);
  newEnvironmentButton.hidden = result.new_environment_available !== true;
  newEnvironmentButton.disabled = creatingEnvironment || openingNavigator;
  newEnvironmentButton.textContent = result.navigator_available === true
    ? 'Reset and restart my Space' : 'Create a new environment (keep existing)';
  document.getElementById('reset-description').hidden = newEnvironmentButton.hidden;
  spaceOptions.hidden = newEnvironmentButton.hidden;
  if (result.incompatibility) spaceOptions.open = true;
  if (['initializing', 'provisioning', 'checking-space'].includes(result.phase)) {
    showActivity(stageLabels[result.stage] || (result.phase === 'provisioning' ? 'Preparing your space' : 'Checking your space'));

  } else {
    stopActivity();
  }
  navigatorAvailable = result.navigator_available === true;
  navigatorButton.hidden = !navigatorAvailable;
  navigatorButton.disabled = openingNavigator || creatingEnvironment;
  status.textContent = result.incompatibility ? `This environment is incompatible: ${result.incompatibility}. You can create a separate environment. Your existing environment will be preserved.` : result.failure || result.message;
  renderStory();
  updateEnvironmentControls();
  if (environmentPanel.open && !environmentListLoaded && !environmentBusy) void loadEnvironments();
}
function invalidateStatus() {
  statusGeneration++;
  window.clearTimeout(statusRefreshTimer);
  statusRefreshTimer = null;
}
function showEnvironmentTransition(fresh) {
  stopActivity();
  environmentListLoaded = false;
  environmentPanel.open = false;
  environmentList.replaceChildren();
  environmentStatus.textContent = 'Open Saved environments to refresh the selected Space.';
  navigatorAvailable = false;
  render({ phase: 'initializing', preparing_new_space: fresh, navigator_available: false,
    environment_management_available: true, message: 'Preparing the selected Space in this window…' });
}
async function refresh(generation = statusGeneration) {
  try {
    const result = await window.__TAURI__.core.invoke('welcome_status');
    if (generation !== statusGeneration) return;
    render(result);
    if (['initializing', 'provisioning', 'checking-space'].includes(result.phase)) {
      statusRefreshTimer = window.setTimeout(() => { statusRefreshTimer = null; void refresh(generation); }, 1000);
    }
  } catch {
    if (generation !== statusGeneration) return;
    stopActivity();
    localFailure = true;
    startupDetails.open = true;
    renderStory();
    status.textContent = 'MAP could not verify this Welcome session. Personal setup is unavailable.';
  }
}
async function openNavigator() {
  if (!navigatorAvailable || openingNavigator || creatingEnvironment || environmentBusy) return;
  openingNavigator = true;
  updateEnvironmentControls();
  navigatorButton.disabled = true;
  newEnvironmentButton.disabled = true;
  status.textContent = 'Opening Space Navigator…';
  showActivity('Opening Space Navigator');
  try {
    await window.__TAURI__.core.invoke('open_space_navigator');
    stopActivity();
  } catch (error) {
    stopActivity();
    status.textContent = typeof error === 'string' ? error : 'MAP could not open Space Navigator. Your personal space is retained.';
    navigatorButton.hidden = false;
    startupDetails.open = true;
  } finally {
    openingNavigator = false;
    updateEnvironmentControls();
    navigatorButton.disabled = false;
    newEnvironmentButton.disabled = false;
  }
}
newEnvironmentButton.addEventListener('click', async () => {
  if (creatingEnvironment || openingNavigator || environmentBusy || newEnvironmentButton.hidden) return;
  creatingEnvironment = true;
  invalidateStatus();
  updateEnvironmentControls();
  newEnvironmentButton.disabled = true;
  navigatorButton.disabled = true;
  status.textContent = 'Starting a fresh Space in this window. Your current Space is kept.';
  showActivity('Restarting your Space');
  try {
    await window.__TAURI__.core.invoke('create_new_environment');
    creatingEnvironment = false;
    showEnvironmentTransition(true);
    await refresh();
  } catch (error) {
    stopActivity();
    creatingEnvironment = false;
    await refresh();
    status.textContent = typeof error === 'string' ? error : 'MAP could not select a new environment. Existing data has been retained.';
    startupDetails.open = true;
    updateEnvironmentControls();
    newEnvironmentButton.disabled = false;
    navigatorButton.disabled = !navigatorAvailable;
  }
});
navigatorButton.addEventListener('click', () => { void openNavigator(); });
function updateEnvironmentControls() {
  const busy = environmentBusy || openingNavigator || creatingEnvironment;
  navigatorButton.disabled = !navigatorAvailable || busy;
  newEnvironmentButton.disabled = busy;
  environmentRefresh.disabled = busy;
  for (const control of environmentList.querySelectorAll('button')) control.disabled = busy || localFailure || !environmentChangesAvailable;
}
function environmentSize(bytes) {
  if (typeof bytes !== 'number') return 'Size unavailable';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) { bytes /= 1024; unit++; }
  return `${new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 }).format(bytes)} ${units[unit]}`;
}
async function loadEnvironments() {
  if (!['foundation-present', 'association-present', 'blocked'].includes(lastStatus?.phase)) {
    environmentStatus.textContent = 'Wait for the selected Space to finish opening.';
    return;
  }
  if (environmentBusy || openingNavigator || creatingEnvironment) return;
  environmentBusy = true; updateEnvironmentControls();
  environmentStatus.textContent = 'Reading saved environments…';
  try {
    const environments = await window.__TAURI__.core.invoke('saved_environments');
    environmentList.replaceChildren();
    for (const item of environments) {
      const card = document.createElement('section'); card.className = 'saved-environment';
      card.dataset.environmentId = item.id;
      const title = document.createElement('h2');
      const created = item.created_seconds ? new Date(item.created_seconds * 1000).toLocaleString() : 'Creation date unavailable';
      const label = item.id === 'local-constitution' ? 'Original environment' : `Environment · ${created}`;
      title.textContent = item.active ? `${label} · Active` : label;
      const info = document.createElement('p'); info.textContent = `${environmentSize(item.size_bytes)}${item.active ? ' · Currently selected' : ' · Compatibility checked on restart'}`;
      card.append(title, info);
      if (!item.active) {
        const actions = document.createElement('div'); actions.className = 'environment-actions';
        const activate = document.createElement('button'); activate.type = 'button'; activate.textContent = 'Reactivate and restart';
        activate.addEventListener('click', () => { void changeEnvironment('activate_saved_environment', item.id); });
        const trash = document.createElement('button'); trash.type = 'button'; trash.textContent = 'Move to Trash';
        trash.addEventListener('click', () => {
          if (environmentBusy || !environmentChangesAvailable || card.querySelector('.environment-confirmation')) return;
          const confirm = document.createElement('div'); confirm.className = 'environment-confirmation';
          const originalInfo = info.textContent;
          info.textContent = 'Move to Trash? Recoverable until Trash is emptied.';
          card.dataset.confirming = 'true';
          const accept = document.createElement('button'); accept.type = 'button'; accept.textContent = 'Confirm move to Trash';
          accept.addEventListener('click', () => { void changeEnvironment('trash_saved_environment', item.id); });
          const cancel = document.createElement('button'); cancel.type = 'button'; cancel.textContent = 'Cancel';
          cancel.addEventListener('click', () => {
            confirm.replaceWith(actions); info.textContent = originalInfo;
            delete card.dataset.confirming; trash.focus({ preventScroll: true });
          });
          confirm.append(accept, cancel); actions.replaceWith(confirm); accept.focus({ preventScroll: true });
        });
        actions.append(activate, trash); card.append(actions);
      }
      environmentList.append(card);
    }
    environmentStatus.textContent = environments.length ? `${environments.length} saved environment${environments.length === 1 ? '' : 's'}. The active environment cannot be removed.` : 'No saved environments found.';
    environmentListLoaded = true;
  } catch (error) {
    environmentStatus.textContent = typeof error === 'string' ? error : 'MAP could not read saved environments. Nothing was changed.';
  } finally {
    environmentBusy = false; updateEnvironmentControls();
  }
}
async function changeEnvironment(command, id) {
  if (environmentBusy || !environmentChangesAvailable || openingNavigator || creatingEnvironment) return;
  environmentBusy = true; updateEnvironmentControls();
  const restarting = command === 'activate_saved_environment';
  if (restarting) invalidateStatus();
  environmentStatus.textContent = restarting ? 'Opening the selected environment in this window…' : 'Moving the inactive environment to Trash…';
  try {
    await window.__TAURI__.core.invoke(command, { id });
    if (restarting) {
      environmentBusy = false;
      showEnvironmentTransition(false);
      await refresh();
      return;
    }
    environmentBusy = false;
    await loadEnvironments();
  } catch (error) {
    environmentStatus.textContent = typeof error === 'string' ? error : 'MAP could not change the environment. Retry or refresh the list.';
    environmentBusy = false;
    if (restarting) await refresh();
    updateEnvironmentControls();
  }
}
environmentPanel.addEventListener('toggle', () => { if (environmentPanel.open && !environmentListLoaded) void loadEnvironments(); });
environmentRefresh.addEventListener('click', () => { void loadEnvironments(); });
showActivity('Starting MAP');
void refresh();
