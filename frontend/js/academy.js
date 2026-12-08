let academyView = 'welcome';

function loadAcademyProgress() {
  try {
    const stored = localStorage.getItem(ACADEMY_PROGRESS_KEY);
    if (!stored) return {};
    const parsed = JSON.parse(stored);
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch (error) {
    console.error('Failed to load academy progress:', error);
    return {};
  }
}

function saveAcademyProgress() {
  localStorage.setItem(ACADEMY_PROGRESS_KEY, JSON.stringify(academyProgress));
}

function getAcademyLessons() {
  return ACADEMY_LESSON_ORDER.map((lessonId) => ACADEMY_LESSONS[lessonId]).filter(Boolean);
}

function getAcademyLesson(lessonId = activeAcademyLessonId) {
  return ACADEMY_LESSONS[lessonId] || ACADEMY_LESSONS[ACTIVE_ACADEMY_LESSON_ID];
}

function getAcademyLessonDisplayTitle(lesson) {
  return lesson?.number ? `${lesson.number}. ${lesson.title}` : lesson?.title || '';
}

function getAcademyLessonProgress(lessonId = activeAcademyLessonId) {
  return academyProgress[lessonId] || {};
}

function getAcademyLessonCompletion(lesson) {
  return Boolean(getAcademyLessonProgress(lesson.id).completedAt);
}

function getAcademyAvailableLessons() {
  return getAcademyLessons().filter((lesson) => !lesson.unavailable);
}

function getAcademyCourseProgressPercent() {
  const availableLessons = getAcademyAvailableLessons();
  if (!availableLessons.length) return 0;
  const completedCount = availableLessons.filter(getAcademyLessonCompletion).length;
  return Math.round((completedCount / availableLessons.length) * 100);
}

function getAcademyLessonStatus(lesson) {
  const progress = getAcademyLessonProgress(lesson.id);
  if (lesson.unavailable) return 'unavailable';
  if (progress.completedAt) return 'completed';
  if (progress.videoStartedAt || progress.codeImportedAt) return 'in-progress';
  return 'available';
}

function getAcademyDocsHref(lesson) {
  return lesson.docsSlug ? `/docs/${lesson.docsSlug}/` : '/docs/academy/';
}

function getAcademyVideoHref(lesson) {
  return lesson.videoId ? `https://www.youtube.com/watch?v=${lesson.videoId}` : '';
}

function setAcademyLessonProgress(lessonId, patch) {
  const previousProgress = getAcademyLessonProgress(lessonId);
  const wasCompleted = Boolean(previousProgress.completedAt);
  academyProgress = {
    ...academyProgress,
    [lessonId]: {
      ...previousProgress,
      ...patch,
      updatedAt: Date.now(),
    },
  };
  saveAcademyProgress();
  const currentProgress = getAcademyLessonProgress(lessonId);
  if (!wasCompleted && currentProgress.completedAt) {
    const lesson = ACADEMY_LESSONS[lessonId];
    trackAnalyticsEvent('academy_lesson_completed', {
      lesson_id: lessonId,
      lesson_number: lesson?.number,
      lesson_title: lesson?.title,
      completion_mode: lesson?.completionMode || 'manual',
      course_progress_percent: getAcademyCourseProgressPercent(),
      contract_id: currentProgress.contractId || undefined,
    });
  }
  renderAcademy();
}

function setAcademyStatus(message, type = 'muted') {
  const statusEl = document.getElementById('academy-verification-status');
  if (!statusEl) return;
  statusEl.textContent = message || '';
  statusEl.classList.remove('error', 'success');
  if (type === 'error' || type === 'success') {
    statusEl.classList.add(type);
  }
}

function setElementText(elementId, value) {
  const element = document.getElementById(elementId);
  if (element) element.textContent = value;
}

function createAcademyElement(tagName, className = '', text = '') {
  const element = document.createElement(tagName);
  if (className) element.className = className;
  if (text) element.textContent = text;
  return element;
}

function setAcademyStepState(elementId, done, doneText, pendingText) {
  const element = document.getElementById(elementId);
  if (!element) return;
  element.textContent = done ? doneText : pendingText;
  element.classList.toggle('complete', Boolean(done));
}

function renderAcademyViewState() {
  const welcomeView = document.getElementById('academy-welcome-view');
  const courseView = document.getElementById('academy-course-view');
  if (welcomeView) welcomeView.hidden = academyView !== 'welcome';
  if (courseView) courseView.hidden = academyView !== 'course';
}

function renderAcademyWelcome() {
  const lessons = getAcademyLessons();
  const availableLessons = getAcademyAvailableLessons();
  const completedCount = availableLessons.filter(getAcademyLessonCompletion).length;
  const percent = getAcademyCourseProgressPercent();
  const container = document.getElementById('academy-curriculum-list');
  const ringEl = document.querySelector('#academy-welcome-view .academy-ring');

  setElementText('academy-course-progress-percent', `${percent}%`);
  setElementText('academy-progress-count', `${completedCount} / ${availableLessons.length}`);
  if (ringEl) {
    ringEl.style.background = `conic-gradient(var(--accent-color) ${percent * 3.6}deg, rgba(255, 255, 255, 0.12) ${percent * 3.6}deg)`;
  }
  if (!container) return;

  container.innerHTML = '';
  lessons.forEach((lesson) => {
    const status = getAcademyLessonStatus(lesson);
    const card = createAcademyElement('button', `academy-course-card ${status}`);
    card.type = 'button';
    card.dataset.lessonId = lesson.id;
    card.setAttribute('aria-label', `${getAcademyLessonDisplayTitle(lesson)}, ${getAcademyStatusLabel(status)}`);

    const statusIcon = {
      'completed': 'fas fa-check-circle',
      'in-progress': 'fas fa-circle',
      'available': 'far fa-circle',
      'unavailable': 'fas fa-lock',
    }[status];

    card.innerHTML = `
      <span class="academy-course-icon">
        <img src="/img/academy-icons/${lesson.icon || lesson.number}.png" alt="" loading="lazy">
        <span>${lesson.number}</span>
      </span>
      <span class="academy-course-card-copy">
        <strong></strong>
        <small></small>
      </span>
      <span class="academy-card-meta"></span>
      <i class="${statusIcon}" aria-hidden="true"></i>
    `;
    // No inline handlers: the Content-Security-Policy runs scripts from files only.
    card.querySelector('img')?.addEventListener('error', (event) => event.currentTarget.remove());
    card.querySelector('strong').textContent = getAcademyLessonDisplayTitle(lesson);
    card.querySelector('small').textContent = lesson.summary;
    card.querySelector('.academy-card-meta').textContent = lesson.unavailable ? 'Not available' : `${lesson.duration} - ${lesson.level}`;
    card.addEventListener('click', () => selectAcademyLesson(lesson.id));
    container.appendChild(card);
  });
}

function getAcademyStatusLabel(status) {
  if (status === 'completed') return 'Completed';
  if (status === 'in-progress') return 'In progress';
  if (status === 'unavailable') return 'Not available';
  return 'Available';
}

function renderAcademyList(listId, items = []) {
  const list = document.getElementById(listId);
  if (!list) return;
  list.innerHTML = '';
  items.forEach((item) => {
    list.appendChild(createAcademyElement('li', '', item));
  });
}

// Audit findings on the Stellar Security Portal that a lesson is built on: each links to its
// public page there.
function renderAcademyFindings(findings) {
  const section = document.getElementById('academy-findings');
  const list = document.getElementById('academy-findings-list');
  if (!section || !list) return;
  list.replaceChildren(...findings.map((finding) => {
    const item = document.createElement('li');
    const link = document.createElement('a');
    link.href = `${PORTAL_URL}/vulnerability/${encodeURIComponent(finding.id)}`;
    link.target = '_blank';
    link.rel = 'noopener';
    link.textContent = finding.title;
    item.append(link, ` (${finding.severity}, ${finding.protocol}, audited by ${finding.auditor})`);
    return item;
  }));
  section.hidden = findings.length === 0;
}

function renderAcademyTooling(lesson) {
  const isUnavailable = Boolean(lesson.unavailable);
  const primaryButton = document.getElementById('academy-import-code');
  const testButton = document.getElementById('academy-run-tests');
  const compileButton = document.getElementById('academy-compile-code');
  const deployButton = document.getElementById('academy-open-deploy');
  const verifyRow = document.getElementById('academy-verify-row');
  const verifyButton = document.getElementById('academy-verify-contract');
  const markButton = document.getElementById('academy-mark-complete');
  const contractInput = document.getElementById('academy-contract-id');
  const envBox = document.getElementById('academy-env-box');
  const liveTitle = document.getElementById('academy-live-title');
  const liveDescription = document.getElementById('academy-live-description');
  const writtenDoc = document.getElementById('academy-written-doc');

  if (primaryButton) {
    const primaryLabel = primaryButton.querySelector('strong');
    const primaryHelp = primaryButton.querySelector('small');
    const primaryIcon = primaryButton.querySelector('i');
    if (lesson.primaryAction === 'ai-assistant') {
      if (primaryLabel) primaryLabel.textContent = 'Open AI Assistant';
      if (primaryHelp) primaryHelp.textContent = 'Prompt the workspace assistant';
      if (primaryIcon) primaryIcon.className = 'fas fa-wand-magic-sparkles';
    } else if (lesson.primaryAction === 'mcp-setup') {
      if (primaryLabel) primaryLabel.textContent = 'Open MCP Setup';
      if (primaryHelp) primaryHelp.textContent = 'Connect Claude Code or Codex';
      if (primaryIcon) primaryIcon.className = 'fas fa-plug';
    } else {
      if (primaryLabel) primaryLabel.textContent = 'Open Course Material';
      if (primaryHelp) primaryHelp.textContent = 'Load lesson files into the editor';
      if (primaryIcon) primaryIcon.className = 'far fa-folder-open';
    }
    primaryButton.disabled = isUnavailable;
  }

  if (writtenDoc) {
    writtenDoc.href = getAcademyDocsHref(lesson);
    writtenDoc.classList.toggle('disabled', isUnavailable || !lesson.docsSlug);
    writtenDoc.setAttribute('aria-disabled', String(isUnavailable || !lesson.docsSlug));
  }

  [testButton, compileButton, deployButton].forEach((button) => {
    if (button) button.disabled = isUnavailable;
  });

  if (deployButton) {
    const label = deployButton.querySelector('strong');
    const help = deployButton.querySelector('small');
    if (lesson.primaryAction === 'mcp-setup') {
      if (label) label.textContent = 'Review Workspace';
      if (help) help.textContent = 'Return to the file editor';
    } else {
      if (label) label.textContent = 'Deploy Contract';
      if (help) help.textContent = 'Open the Testnet deploy flow';
    }
  }

  const needsDeployment = lesson.completionMode === 'deploy';
  if (envBox) envBox.hidden = isUnavailable || !needsDeployment;
  if (verifyRow) verifyRow.hidden = isUnavailable || !needsDeployment;
  if (verifyButton) verifyButton.disabled = isUnavailable || !needsDeployment;
  if (contractInput && activeAcademyLessonId !== lesson.id) contractInput.value = '';
  if (markButton) {
    markButton.hidden = isUnavailable || needsDeployment;
    markButton.disabled = isUnavailable;
  }
  if (liveTitle) liveTitle.textContent = isUnavailable ? 'Not Available' : needsDeployment ? 'Live Environment' : 'Lesson Completion';
  if (liveDescription) {
    liveDescription.textContent = isUnavailable
      ? 'This course has no material.'
      : needsDeployment
        ? 'Deploy to Testnet, then paste the contract ID here to verify completion.'
        : 'Mark this course complete after you finish the tutorial and checklist.';
  }
}

function renderAcademyCourse() {
  const lesson = getAcademyLesson();
  const progress = getAcademyLessonProgress(lesson.id);
  const completed = Boolean(progress.completedAt);
  const videoStarted = Boolean(progress.videoStartedAt);
  const codeImported = Boolean(progress.codeImportedAt);
  const status = getAcademyLessonStatus(lesson);
  const verifiedLink = document.getElementById('academy-verified-link');
  const contractInput = document.getElementById('academy-contract-id');
  const youtubeLink = document.getElementById('academy-youtube-link');

  setElementText('academy-course-eyebrow', `Lesson ${lesson.number} - ${lesson.course}`);
  setElementText('academy-course-title', getAcademyLessonDisplayTitle(lesson));
  setElementText('academy-course-summary', lesson.summary);
  setElementText('academy-course-level', lesson.level || 'Course');
  setElementText('academy-course-duration', lesson.duration || '');
  setElementText('academy-course-format', lesson.format || '');
  setElementText('academy-current-video-title', lesson.videoTitle || getAcademyLessonDisplayTitle(lesson));

  const stateEl = document.getElementById('academy-lesson-state');
  if (stateEl) {
    stateEl.textContent = getAcademyStatusLabel(status);
    stateEl.className = `academy-state-pill ${status}`;
  }

  renderAcademyList('academy-objectives-list', lesson.objectives || ["This course isn't available."]);
  renderAcademyList('academy-practice-list', lesson.practice || ['This course has no material.']);
  renderAcademyFindings(lesson.portalFindings || []);
  setAcademyStepState('academy-video-progress', videoStarted, 'Started', 'Not started');
  setAcademyStepState('academy-import-progress', codeImported, getAcademyPrimaryProgressLabel(lesson), getAcademyPrimaryPendingLabel(lesson));
  setAcademyStepState(
    'academy-complete-progress',
    completed,
    lesson.completionMode === 'deploy' ? 'Deployment verified' : 'Lesson completed',
    lesson.completionMode === 'deploy' ? 'Deployment not verified' : 'Checklist not completed',
  );

  if (progress.contractId && contractInput && !contractInput.value) {
    contractInput.value = progress.contractId;
  }
  if (verifiedLink) {
    if (progress.contractId) {
      verifiedLink.href = `${ACADEMY_TESTNET_EXPERT_BASE}/${progress.contractId}`;
      verifiedLink.classList.add('visible');
    } else {
      verifiedLink.classList.remove('visible');
    }
  }
  if (youtubeLink) {
    const videoHref = getAcademyVideoHref(lesson);
    if (videoHref) {
      youtubeLink.href = videoHref;
      youtubeLink.hidden = false;
    } else {
      youtubeLink.href = '#';
      youtubeLink.hidden = true;
    }
  }

  renderAcademyTooling(lesson);
}

function getAcademyPrimaryProgressLabel(lesson) {
  if (lesson.primaryAction === 'ai-assistant') return 'Assistant opened';
  if (lesson.primaryAction === 'mcp-setup') return 'MCP setup opened';
  return 'Code imported';
}

function getAcademyPrimaryPendingLabel(lesson) {
  if (lesson.primaryAction === 'ai-assistant') return 'Assistant not opened';
  if (lesson.primaryAction === 'mcp-setup') return 'MCP setup not opened';
  return 'Code not imported';
}

function renderAcademy() {
  renderAcademyViewState();
  renderAcademyWelcome();
  if (academyView === 'course') {
    renderAcademyCourse();
  }
}

function renderAcademyProgress() {
  renderAcademy();
}

// The lesson video is a plain embedded player from youtube-nocookie.com: the page runs no
// YouTube script (its Content-Security-Policy allows only its own scripts, and only this
// player as a frame). A lesson counts as started when the user clicks into the player, which
// moves focus from the page to the frame.
const ACADEMY_VIDEO_ORIGIN = 'https://www.youtube-nocookie.com';

function academyVideoEmbedUrl(videoId) {
  return `${ACADEMY_VIDEO_ORIGIN}/embed/${encodeURIComponent(videoId)}?rel=0`;
}

function initAcademyVideo() {
  const lesson = getAcademyLesson();
  const stage = document.getElementById('academy-video-stage');
  if (!stage || academyView !== 'course') return;

  if (academyYoutubePlayer && typeof academyYoutubePlayer.destroy === 'function') {
    academyYoutubePlayer.destroy();
    academyYoutubePlayer = null;
  }

  if (!lesson.videoId) {
    stage.innerHTML = `
      <div class="academy-video-placeholder">
        <i class="fab fa-youtube"></i>
        <span>${lesson.unavailable ? "This course isn't available." : 'This lesson has no video.'}</span>
      </div>
    `;
    return;
  }

  const frame = document.createElement('iframe');
  frame.id = 'academy-youtube-player';
  frame.src = academyVideoEmbedUrl(lesson.videoId);
  frame.title = lesson.title ? `Video: ${lesson.title}` : 'Lesson video';
  frame.allow = 'accelerometer; encrypted-media; gyroscope; picture-in-picture; fullscreen';
  frame.referrerPolicy = 'strict-origin-when-cross-origin';
  frame.loading = 'lazy';
  stage.replaceChildren(frame);

  const onBlur = () => {
    if (document.activeElement === frame) {
      setAcademyLessonProgress(lesson.id, { videoStartedAt: Date.now() });
      window.removeEventListener('blur', onBlur);
    }
  };
  window.addEventListener('blur', onBlur);
  academyYoutubePlayer = {
    destroy() {
      window.removeEventListener('blur', onBlur);
      frame.remove();
    },
  };
}

function selectAcademyLesson(lessonId) {
  activeAcademyLessonId = ACADEMY_LESSONS[lessonId] ? lessonId : ACTIVE_ACADEMY_LESSON_ID;
  academyView = 'course';
  setAcademyStatus('');
  renderAcademy();
  initAcademyVideo();
}

function showAcademyWelcome() {
  academyView = 'welcome';
  setAcademyStatus('');
  if (academyYoutubePlayer && typeof academyYoutubePlayer.destroy === 'function') {
    academyYoutubePlayer.destroy();
    academyYoutubePlayer = null;
  }
  renderAcademy();
}

function openAcademyPrimaryTool() {
  const lesson = getAcademyLesson();
  if (lesson.unavailable) return;

  if (lesson.primaryAction === 'ai-assistant') {
    activateAiTab('assistant');
    activatePanel('ai-panel', { splitRatio: 0.36 });
    setAcademyLessonProgress(lesson.id, { codeImportedAt: Date.now() });
    return;
  }

  if (lesson.primaryAction === 'mcp-setup') {
    activateAiTab('mcp');
    activatePanel('ai-panel', { splitRatio: 0.44 });
    setAcademyLessonProgress(lesson.id, { codeImportedAt: Date.now() });
    return;
  }

  importAcademyLessonCode();
}

// A lesson whose code ships with the IDE (frontend/academy/<projectDir>): its source files on
// top of the default template, so it builds with the same Cargo.toml as a new workspace.
const ACADEMY_PROJECT_FILES = Object.freeze(['src/lib.rs', 'src/test.rs']);

async function loadAcademyProject(lesson) {
  const projectFiles = await loadDefaultFiles();
  for (const path of ACADEMY_PROJECT_FILES) {
    const response = await fetch(`/academy/${encodeURIComponent(lesson.projectDir)}/${path}?v=0.8.2`);
    if (!response.ok) {
      throw new Error(`Couldn't load the lesson's ${path} (${response.status}).`);
    }
    projectFiles[path] = await response.text();
  }
  await createWorkspace(lesson.title, projectFiles, { type: 'academy', lesson: lesson.id });
  setWorkspaceStatus(`Loaded the ${lesson.title} lesson.`);
}

async function importAcademyLessonCode() {
  const lesson = getAcademyLesson();
  if (lesson.unavailable) {
    setAcademyStatus("This course isn't available.");
    return;
  }
  if (!lesson.githubUrl && !lesson.projectDir) return;

  const button = document.getElementById('academy-import-code');
  if (button) button.disabled = true;
  setAcademyStatus(lesson.projectDir ? `Loading ${lesson.title}...` : `Importing ${lesson.title} from GitHub...`);
  try {
    if (lesson.projectDir) {
      await loadAcademyProject(lesson);
    } else {
      await loadWorkspaceFromGithub(lesson.githubUrl, { createNew: true });
    }
    setAcademyLessonProgress(lesson.id, { codeImportedAt: Date.now() });
    setWorkspaceStatus('Academy lesson code imported.');
    activatePanel('create-panel', { resetSplit: true });
    setAcademyStatus('Code imported. Run the tests next.', 'success');
  } catch (error) {
    setAcademyStatus(error?.message || 'Failed to import lesson code.', 'error');
  } finally {
    if (button) button.disabled = false;
  }
}

// Whether a lesson's own code is in the editor, opening its workspace if it isn't. A lesson without
// code of its own works on whatever is open.
function openAcademyWorkspace(lesson) {
  if (lesson.primaryAction !== 'import') return true;
  const belongs = (workspace) => {
    const source = workspace?.source;
    return lesson.projectDir
      ? source?.type === 'academy' && source.lesson === lesson.id
      : source?.type === 'github' && source.url === lesson.githubUrl;
  };
  if (belongs(getActiveWorkspace())) return true;
  const workspace = workspaces.find(belongs);
  if (!workspace) {
    setAcademyStatus("This course's code isn't in your workspaces. Use Open Course Material first.", 'error');
    return false;
  }
  setActiveWorkspace(workspace.id);
  return true;
}

async function runAcademyTests() {
  if (getAcademyLesson().unavailable || !openAcademyWorkspace(getAcademyLesson())) return;
  activatePanel('test-panel', { splitRatio: 0.38 });
  await runTests();
}

async function compileAcademyCode() {
  if (getAcademyLesson().unavailable || !openAcademyWorkspace(getAcademyLesson())) return;
  activatePanel('build-panel', { splitRatio: 0.38 });
  await compileCode();
}

function openAcademyDeploy() {
  const lesson = getAcademyLesson();
  if (lesson.unavailable) return;
  if (lesson.primaryAction === 'mcp-setup') {
    activatePanel('create-panel', { resetSplit: true });
    return;
  }
  if (!openAcademyWorkspace(lesson)) return;
  setActiveNetwork('TESTNET', { persist: true, logToDeployConsole: true });
  activatePanel('deploy-panel', { splitRatio: 0.38 });
}

function isValidContractId(contractId) {
  if (!contractId) return false;
  if (StellarSdk.StrKey?.isValidContract) {
    return StellarSdk.StrKey.isValidContract(contractId);
  }
  try {
    StellarSdk.StrKey.decodeContract(contractId);
    return true;
  } catch {
    return false;
  }
}

async function verifyAcademyContract() {
  const lesson = getAcademyLesson();
  if (lesson.unavailable || lesson.completionMode !== 'deploy') return;
  const input = document.getElementById('academy-contract-id');
  const button = document.getElementById('academy-verify-contract');
  const contractId = input?.value.trim();

  if (!isValidContractId(contractId)) {
    setAcademyStatus('Enter a valid Stellar contract id that starts with C.', 'error');
    return;
  }

  if (button) button.disabled = true;
  setAcademyStatus('Checking Testnet for the deployed contract...');
  try {
    const client = await StellarSdk.contract.Client.from({
      contractId,
      rpcUrl: ACADEMY_TESTNET_RPC_URL,
      networkPassphrase: StellarSdk.Networks.TESTNET,
    });
    const methodNames = client.spec.funcs().map((fn) => fn.name().toString());
    const missingMethods = (lesson.expectedMethods || []).filter((method) => !methodNames.includes(method));
    if (missingMethods.length) {
      throw new Error(`Contract found, but it is missing: ${missingMethods.join(', ')}.`);
    }
    setAcademyLessonProgress(lesson.id, {
      completedAt: Date.now(),
      contractId,
    });
    setAcademyStatus('Course complete. Testnet deployment verified.', 'success');
  } catch (error) {
    console.error(error);
    setAcademyStatus(error?.message || 'Could not verify this Testnet contract.', 'error');
  } finally {
    if (button) button.disabled = false;
  }
}

function completeAcademyLesson() {
  const lesson = getAcademyLesson();
  if (lesson.unavailable || lesson.completionMode === 'deploy') return;
  setAcademyLessonProgress(lesson.id, {
    completedAt: Date.now(),
    videoStartedAt: getAcademyLessonProgress(lesson.id).videoStartedAt || Date.now(),
  });
  setAcademyStatus('Course marked complete.', 'success');
}

function openAcademyWrittenDoc(event) {
  const lesson = getAcademyLesson();
  if (lesson.unavailable || !lesson.docsSlug) {
    event.preventDefault();
  }
}

function setupAcademy() {
  renderAcademy();

  const backButton = document.getElementById('academy-back-to-list');
  const importButton = document.getElementById('academy-import-code');
  const testButton = document.getElementById('academy-run-tests');
  const compileButton = document.getElementById('academy-compile-code');
  const deployButton = document.getElementById('academy-open-deploy');
  const verifyButton = document.getElementById('academy-verify-contract');
  const markButton = document.getElementById('academy-mark-complete');
  const contractInput = document.getElementById('academy-contract-id');
  const writtenDoc = document.getElementById('academy-written-doc');

  if (backButton) backButton.addEventListener('click', showAcademyWelcome);
  if (importButton) importButton.addEventListener('click', openAcademyPrimaryTool);
  if (testButton) testButton.addEventListener('click', runAcademyTests);
  if (compileButton) compileButton.addEventListener('click', compileAcademyCode);
  if (deployButton) deployButton.addEventListener('click', openAcademyDeploy);
  if (verifyButton) verifyButton.addEventListener('click', verifyAcademyContract);
  if (markButton) markButton.addEventListener('click', completeAcademyLesson);
  if (writtenDoc) writtenDoc.addEventListener('click', openAcademyWrittenDoc);
  if (contractInput) {
    contractInput.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        verifyAcademyContract();
      }
    });
    contractInput.addEventListener('input', () => setAcademyStatus(''));
  }
}

// Monaco comes from this server (scripts/vendor-frontend.sh), not a CDN.
require.config({ paths: { vs: '/vendor/monaco-editor/vs' }, urlArgs: 'v=0.8.2' });
