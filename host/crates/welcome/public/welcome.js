'use strict';
const status = document.getElementById('status');
const newEnvironmentButton = document.getElementById('new-environment');
let creatingEnvironment = false;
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
    recovery: ['Your Space needs a compatible environment.', lastStatus?.new_environment_available === true ? 'Reset to start a fresh Space.' : 'Review the setup details before continuing.', ''],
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
    ? (lastStatus?.new_environment_available === true
      ? 'This version of MAP cannot open this environment. Reset and restart to begin a fresh Space. Your current environment and its data will be moved to Trash.'
      : 'This version of MAP cannot open this environment. Reset is currently unavailable. Review the setup details.')
    : 'Review the setup details below before trying again.');
}
// Only the approved packaged page runs here. All text is rendered as text,
// and the backend never supplies credentials, target IDs or an execution permit.
function render(result) {
  lastStatus = result;
  localFailure = false;
  newEnvironmentButton.hidden = result.new_environment_available !== true;
  newEnvironmentButton.disabled = creatingEnvironment || openingNavigator;
  newEnvironmentButton.textContent = 'Reset and restart my Space';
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
  status.textContent = result.incompatibility
    ? `This environment is incompatible: ${result.incompatibility}. ${result.new_environment_available === true
      ? 'Reset starts a fresh Space and moves the current environment to Trash.'
      : 'Reset is currently unavailable. Review the setup details.'}`
    : result.failure || result.message;
  renderStory();
  updateEnvironmentControls();
}
function invalidateStatus() {
  statusGeneration++;
  window.clearTimeout(statusRefreshTimer);
  statusRefreshTimer = null;
}
function showEnvironmentTransition() {
  stopActivity();
  navigatorAvailable = false;
  render({ phase: 'initializing', preparing_new_space: true, navigator_available: false,
    message: 'Preparing the selected Space in this window…' });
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
  if (!navigatorAvailable || openingNavigator || creatingEnvironment) return;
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
  if (creatingEnvironment || openingNavigator || newEnvironmentButton.hidden) return;
  creatingEnvironment = true;
  invalidateStatus();
  updateEnvironmentControls();
  newEnvironmentButton.disabled = true;
  navigatorButton.disabled = true;
  status.textContent = 'Moving the current environment to Trash and starting a fresh Space in this window.';
  showActivity('Restarting your Space');
  try {
    await window.__TAURI__.core.invoke('create_new_environment');
    creatingEnvironment = false;
    showEnvironmentTransition();
    await refresh();
  } catch (error) {
    stopActivity();
    creatingEnvironment = false;
    await refresh();
    status.textContent = typeof error === 'string' ? error : 'MAP could not finish resetting your environment. Review the setup details.';
    startupDetails.open = true;
    updateEnvironmentControls();
    newEnvironmentButton.disabled = false;
    navigatorButton.disabled = !navigatorAvailable;
  }
});
navigatorButton.addEventListener('click', () => { void openNavigator(); });
function updateEnvironmentControls() {
  const busy = openingNavigator || creatingEnvironment;
  navigatorButton.disabled = !navigatorAvailable || busy;
  newEnvironmentButton.disabled = busy;
}
showActivity('Starting MAP');
void refresh();
