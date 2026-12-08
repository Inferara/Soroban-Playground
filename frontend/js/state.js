let editor;
let publicKey = null;
let keypair;
let rpc;
let horizon;
let rpcUrl;
let horizonUrl;
let networkPassphrase;
let network = 'TESTNET';
let walletKitAddress = null;
const contractSpecCache = new Map();
const friendbotUrls = {
  TESTNET: 'https://friendbot.stellar.org',
  FUTURENET: 'https://friendbot-futurenet.stellar.org',
};
const LOCAL_NETWORK_CONFIG_KEY = 'local-network-config';
const SELECTED_NETWORK_KEY = 'selected-network';
const LEGACY_EXPLORE_NETWORK_KEY = 'last-explore-network';
const THEME_STORAGE_KEY = 'soropg-theme';
const ACADEMY_PROGRESS_KEY = 'soropg-academy-progress';
const SUPPORTED_NETWORKS = new Set(['TESTNET', 'LOCAL', 'FUTURENET', 'PUBLIC']);
const DEFAULT_LOCAL_NETWORK_CONFIG = Object.freeze({
  rpcUrl: 'http://localhost:8000/rpc',
  horizonUrl: 'http://localhost:8000',
  networkPassphrase: 'Standalone Network ; February 2017',
});
let localNetworkConfig = null;
let fundingMessageTimeout = null;
let fundingMessageInterval = null;
let fundingMessageId = 0;
let academyProgress = {};
let academyYoutubePlayer = null;
const PANEL_MIN_HEIGHT = 200;
let defaultPanelSplitRatio = null;
let lastPanelSplitRatio = null;
let isPanelCollapsed = false;
let currentTheme = localStorage.getItem(THEME_STORAGE_KEY) === 'light' ? 'light' : 'dark';

document.body.dataset.theme = currentTheme;

// Initialize Stellar Wallet Kit
const { StellarWalletsKit, KitEventType, SwkAppDarkTheme, defaultModules } = window.MyWalletKit;
StellarWalletsKit.init({
  theme: SwkAppDarkTheme,
  modules: defaultModules(),
});

const WORKSPACE_STORAGE_KEY = 'soropg-workspaces';
const LEGACY_FILES_STORAGE_KEY = 'soroban-files';
const WORKSPACE_SCHEMA_VERSION = 1;
const MCP_API_KEY_STORAGE_KEY = 'soropg-mcp-api-key';

// What the server offers (GET /api/features, src/routes/features.rs), fetched once per page
// load: optional features, and where this build serves its MCP package.
let serverFeaturesPromise = null;
function getServerFeatures() {
  if (!serverFeaturesPromise) {
    serverFeaturesPromise = fetch('/api/features', { cache: 'no-store' })
      .then((response) => (response.ok ? response.json() : {}))
      .catch(() => ({}));
  }
  return serverFeaturesPromise;
}
const MCP_HEARTBEAT_MS = 25_000;
const MCP_POLL_MS = 2_000;
const MCP_PUBLISH_DEBOUNCE_MS = 1_000;
const MAIN_SOURCE_CANDIDATES = ['src/lib.rs', 'lib.rs'];
const ACADEMY_TESTNET_RPC_URL = 'https://soroban-testnet.stellar.org';
const ACADEMY_TESTNET_EXPERT_BASE = 'https://stellar.expert/explorer/testnet/contract';
const ACADEMY_LESSONS = Object.freeze({
  'foundations-hello-world': Object.freeze({
    id: 'foundations-hello-world',
    number: 1,
    title: 'Hello World: Build, Test, and Deploy',
    course: 'Foundations',
    format: 'Written + Practice',
    duration: '35m',
    level: 'Beginner',
    summary: 'Create a basic Soroban contract in SoroPG, understand the Rust contract structure, run your first unit test, build the WASM, deploy to testnet, and invoke the contract from the IDE.',
    githubUrl: 'https://github.com/stellar/soroban-examples/tree/main/hello_world',
    docsSlug: 'academy/hello-world-build-test-deploy',
    preferredFile: 'src/lib.rs',
    expectedMethods: Object.freeze(['hello']),
    primaryAction: 'import',
    completionMode: 'deploy',
    videoId: 'iCYl0AqM4Tk',
    videoTitle: 'Hello World contract walkthrough',
    objectives: Object.freeze([
      'Identify the contract struct, impl block, exported function, and Soroban SDK types in a Rust contract.',
      'Run the included unit test before changing deployment state.',
      'Build a WASM artifact, deploy it to Stellar Testnet, and verify the exported hello function.',
      'Use the IDE contract explorer to invoke the deployed function with a string argument.',
    ]),
    sections: Object.freeze([
      Object.freeze({
        title: '1. Import the starter contract',
        body: 'Open the course material to load Stellar\'s hello world example into a fresh SoroPG workspace. Start in src/lib.rs and find the HelloContract type, the #[contractimpl] block, and the hello(env, to) function.',
        action: 'Open Course Material',
      }),
      Object.freeze({
        title: '2. Read the Rust contract shape',
        body: 'The contract is intentionally small: Env gives access to ledger APIs, String represents text passed through the contract interface, and Vec<String> is the return value. Notice that public contract functions are ordinary Rust associated functions exposed through the macro.',
        action: 'Inspect src/lib.rs',
      }),
      Object.freeze({
        title: '3. Run the unit test',
        body: 'Switch to the Test panel and run the template test. The test registers the contract in a simulated environment and calls hello with a string. Treat this as the fast feedback loop before every build.',
        action: 'Run Unit Tests',
      }),
      Object.freeze({
        title: '4. Build, deploy, and invoke',
        body: 'Build the WASM, connect or create a testnet wallet, deploy the contract, then paste the contract id back into Academy. After verification, open Explore, load the contract id, and invoke hello from the generated interface.',
        action: 'Deploy Contract',
      }),
    ]),
    practice: Object.freeze([
      'Change the returned greeting string, rerun tests, and confirm the test catches any mismatch.',
      'Deploy only after tests and build both pass.',
      'Invoke hello with your own name-like string from the Explore panel.',
    ]),
  }),
  'ai-assisted-development': Object.freeze({
    id: 'ai-assisted-development',
    number: 2,
    title: 'AI-Assisted Contract Development',
    course: 'AI Workflow',
    format: 'Written + Practice',
    duration: '30m',
    level: 'Beginner',
    summary: 'Use the built-in AI assistant to add new functions, refactor contract code, explain compiler errors, generate tests, and speed up the edit-build-test loop without losing control of the code.',
    githubUrl: 'https://github.com/stellar/soroban-examples/tree/main/hello_world',
    docsSlug: 'academy/ai-assisted-contract-development',
    preferredFile: 'src/lib.rs',
    expectedMethods: Object.freeze([]),
    primaryAction: 'ai-assistant',
    completionMode: 'manual',
    videoId: 'Q0xSM5Uz6bE',
    videoTitle: 'AI-assisted contract development workflow',
    objectives: Object.freeze([
      'Use the assistant as an editor and reviewer while keeping every code change visible in the workspace.',
      'Ask for small, testable contract changes instead of broad rewrites.',
      'Use compiler errors and failing tests as precise prompts for the next assistant turn.',
      'Generate or refine tests before accepting behavior changes.',
    ]),
    sections: Object.freeze([
      Object.freeze({
        title: '1. Start from working code',
        body: 'Use the hello world workspace from Lesson 1 or any current contract that already builds. Run tests once before asking for changes so you know the baseline is clean.',
        action: 'Use Current Workspace',
      }),
      Object.freeze({
        title: '2. Ask for one narrow edit',
        body: 'Open AI Assistant and ask for a concrete addition such as "add a goodbye function that returns [bye, name] and update the tests". Keep prompts scoped to one behavior so the diff is easy to review.',
        action: 'Open AI Assistant',
      }),
      Object.freeze({
        title: '3. Review before you run',
        body: 'Read the changed Rust code in the editor. Check exported method names, SDK types, and test expectations. If something looks unclear, ask the assistant to explain the exact line instead of accepting it blindly.',
        action: 'Review the diff',
      }),
      Object.freeze({
        title: '4. Close the loop with tests',
        body: 'Run tests, then use any compiler or assertion error as the next prompt. A useful pattern is: paste the error, say what you expected, and ask for the smallest fix.',
        action: 'Run Unit Tests',
      }),
    ]),
    practice: Object.freeze([
      'Ask the assistant to add one exported function and one unit test for it.',
      'Ask it to explain a compiler error in plain language, then make the smallest fix.',
      'Ask for a refactor that improves naming without changing public behavior.',
    ]),
  }),
  'agentic-ai-mcp': Object.freeze({
    id: 'agentic-ai-mcp',
    number: 3,
    title: 'SoroPG + Agentic AI = Magic: Claude Code or Codex via MCP',
    course: 'AI Workflow',
    format: 'Written + Setup',
    duration: '30m',
    level: 'Intermediate',
    summary: 'Install and connect an MCP server so external agentic coding tools can read, edit, and improve SoroPG projects, turning the browser IDE into an AI-native contract development workspace.',
    githubUrl: '',
    docsSlug: 'academy/agentic-ai-mcp',
    preferredFile: 'src/lib.rs',
    expectedMethods: Object.freeze([]),
    primaryAction: 'mcp-setup',
    completionMode: 'manual',
    videoId: 'ghqTJ0yW1O4',
    videoTitle: 'Connecting SoroPG to agentic coding tools',
    objectives: Object.freeze([
      'Understand the browser tab as the bridge between SoroPG workspaces and an external MCP client.',
      'Generate a SoroPG browser key and add the MCP server to Claude Code, Codex, or another MCP client.',
      'Confirm the agent can list projects before allowing edits.',
      'Use agentic tools for multi-file improvements while keeping SoroPG as the live contract workspace.',
    ]),
    sections: Object.freeze([
      Object.freeze({
        title: '1. Open the MCP setup panel',
        body: 'The MCP setup screen shows the browser bridge status, the API URL, active workspace, last sync time, and the JSON config your local client needs.',
        action: 'Open MCP Setup',
      }),
      Object.freeze({
        title: '2. Generate a browser key',
        body: 'Generate a key in SoroPG. This authorizes your local MCP server to reach the workspaces in this open browser tab, so keep the tab open while the agent works.',
        action: 'Generate Key',
      }),
      Object.freeze({
        title: '3. Install the MCP server in your client',
        // The MCP server must talk to this IDE, so the step names its address.
        body: `Use Node.js 20 or newer and configure your MCP client with the command MCP Setup shows: it runs the MCP package this IDE serves, with SOROPG_API_URL=${window.location.origin} (this IDE's API URL, also shown in MCP Setup) and SOROPG_API_KEY set to your key. Use the setup docs for your client, reload the client, then ask it to run soropg_list_projects.`,
        action: 'Open Setup Docs',
      }),
      Object.freeze({
        title: '4. Let the agent make a controlled edit',
        body: 'Ask Claude Code or Codex to inspect the active project, explain the contract, and make one small improvement. Return to SoroPG, review the changed files, then run tests and build.',
        action: 'Run Agent Task',
      }),
    ]),
    practice: Object.freeze([
      'Ask the external agent to list SoroPG projects and identify the active workspace.',
      'Ask it to add or improve one test, then verify the result in SoroPG.',
      'Ask it to summarize every file it changed before you deploy anything.',
    ]),
  }),
  'soroban-state-storage-types': Object.freeze({
    id: 'soroban-state-storage-types',
    number: 4,
    title: 'State, Storage, and Data Types in Soroban',
    course: 'Core Soroban',
    level: 'Intermediate',
    summary: 'Learn how contracts store data using instance, persistent, and temporary storage; build a counter or profile contract; and understand DataKey, Address, Symbol, Vec, Map, and custom contract types.',
    unavailable: true,
  }),
  'authorization-auth-systems': Object.freeze({
    id: 'authorization-auth-systems',
    number: 5,
    title: 'Authorization: Building authentication systems',
    course: 'Core Soroban',
    level: 'Intermediate',
    summary: 'Add real access control with require_auth, admin-only functions, user-owned state, and safe initialization patterns so students understand who is allowed to do what on-chain.',
    unavailable: true,
  }),
  'openzeppelin-token': Object.freeze({
    id: 'openzeppelin-token',
    number: 6,
    title: 'Building a Token with OpenZeppelin',
    course: 'Applied Contracts',
    level: 'Intermediate',
    summary: 'Use the OpenZeppelin wizard to create a fungible stablecoin token that can be swapped 1:1 with USDC.',
    unavailable: true,
  }),
  'events-errors-ux': Object.freeze({
    id: 'events-errors-ux',
    number: 7,
    title: 'Events, Errors, and Better Contract UX',
    course: 'Core Soroban',
    level: 'Intermediate',
    summary: 'Add structured events for indexing and debugging, replace panics with custom errors, and design contract functions that are easier for frontends, explorers, and AI tools to understand.',
    unavailable: true,
  }),
  'testing-soroban-contracts': Object.freeze({
    id: 'testing-soroban-contracts',
    number: 8,
    title: 'Testing Soroban Contracts',
    course: 'Quality',
    level: 'Intermediate',
    summary: 'Write useful unit tests with soroban-sdk test utilities, mock authorization, test failures, inspect emitted events, simulate ledger time, and build confidence before deploying to testnet.',
    unavailable: true,
  }),
  'security-missing-admin-auth': Object.freeze({
    id: 'security-missing-admin-auth',
    icon: 9,
    number: 9,
    title: 'Security: The Admin Check That Was Never There',
    course: 'Security',
    format: 'Written + Practice',
    duration: '25m',
    level: 'Intermediate',
    summary: 'An admin-only setter that never asks for the admin\'s signature: anyone can change a price feed\'s fee. Find it, see why a test with mock_all_auths() misses it, and fix it with require_auth.',
    projectDir: 'security-missing-admin-auth',
    docsSlug: 'academy/security-missing-admin-auth',
    preferredFile: 'src/lib.rs',
    expectedMethods: Object.freeze([]),
    primaryAction: 'import',
    completionMode: 'manual',
    portalFindings: Object.freeze([
      Object.freeze({ id: 735, title: 'Missing admin authorization in set_invocation_costs_config() allows anyone to set invocation costs', severity: 'High', protocol: 'Reflector', auditor: 'Code4rena' }),
      Object.freeze({ id: 807, title: 'Unauthorized fee draining from flash loan receivers', severity: 'High', protocol: 'Alula', auditor: 'Halborn' }),
    ]),
    objectives: Object.freeze([
      'Spot a state-changing function that never calls require_auth for the address allowed to use it.',
      'Explain why env.mock_all_auths() lets such a bug pass its tests, and check env.auths() instead.',
      'Write a test where a stranger signs the call and the contract still refuses it.',
    ]),
    sections: Object.freeze([
      Object.freeze({
        title: '1. Load the lesson project',
        body: 'Open the course material. src/lib.rs is a price feed with an admin and a per-read fee; src/test.rs describes how it should behave.',
        action: 'Open Course Material',
      }),
      Object.freeze({
        title: '2. Run the tests and read the failures',
        body: 'Two tests fail: a stranger changes the fee, and changing it never asks for the admin\'s signature. Compare set_fee with set_admin, which does check.',
        action: 'Run Unit Tests',
      }),
      Object.freeze({
        title: '3. Fix the contract, not the tests',
        body: 'Load the admin and call require_auth on it before anything changes. Then run the tests again until all four pass.',
        action: 'Run Unit Tests',
      }),
    ]),
    practice: Object.freeze([
      'Make all four tests pass without editing src/test.rs.',
      'Run Scout on the shipped code and on your fix, and note what it reports.',
      'Read the two portal findings: whose signature was missing in each?',
    ]),
  }),
  'security-reinitialization': Object.freeze({
    id: 'security-reinitialization',
    icon: 9,
    number: 10,
    title: 'Security: Initialize Once',
    course: 'Security',
    format: 'Written + Practice',
    duration: '25m',
    level: 'Intermediate',
    summary: 'A vault set up by an initialize function that anyone can call again, taking the admin role and the reserve with it. Guard it, and see why a constructor is the better design for new contracts.',
    projectDir: 'security-reinitialization',
    docsSlug: 'academy/security-reinitialization',
    preferredFile: 'src/lib.rs',
    expectedMethods: Object.freeze([]),
    primaryAction: 'import',
    completionMode: 'manual',
    portalFindings: Object.freeze([
      Object.freeze({ id: 73, title: 'Initialize bond_contract Again', severity: 'Critical', protocol: 'BondHive', auditor: 'CoinFabrik' }),
      Object.freeze({ id: 309, title: 'Token can be re-initialized', severity: 'High', protocol: 'Wombat Exchange', auditor: 'Veridise' }),
      Object.freeze({ id: 618, title: 'It Is Possible To Front-Run The Initialization Of The Orchestrator Contract', severity: 'Medium', protocol: 'EquitX', auditor: 'Runtime Verification' }),
    ]),
    objectives: Object.freeze([
      'Recognise an initializer with no guard against a second call.',
      'Refuse a second initialize with a contract error, checked before anything is written.',
      'Explain how __constructor removes both re-initialization and front-running of the setup call.',
    ]),
    sections: Object.freeze([
      Object.freeze({
        title: '1. Load the lesson project',
        body: 'Open the course material. src/lib.rs is a vault whose admin and reserve are set by initialize after deployment.',
        action: 'Open Course Material',
      }),
      Object.freeze({
        title: '2. Run the tests',
        body: 'A second initialize goes through, and the attacker becomes the admin. Note that require_auth does not help: the attacker signs their own call.',
        action: 'Run Unit Tests',
      }),
      Object.freeze({
        title: '3. Guard the initializer',
        body: 'Return Error::AlreadyInitialized when the vault already has an admin. Then read the written lesson for the constructor version.',
        action: 'Run Unit Tests',
      }),
    ]),
    practice: Object.freeze([
      'Make all three tests pass without editing src/test.rs.',
      'Rewrite the vault with __constructor instead of initialize, and adapt the tests to it.',
      'Read the portal findings: which of them would a constructor have prevented?',
    ]),
  }),
  'security-silent-math-failures': Object.freeze({
    id: 'security-silent-math-failures',
    icon: 9,
    number: 11,
    title: 'Security: Arithmetic That Fails Quietly',
    course: 'Security',
    format: 'Written + Practice',
    duration: '25m',
    level: 'Intermediate',
    summary: 'checked_sub(...).unwrap_or(0) turns an impossible withdrawal into a zero balance and a full payout. Replace silent defaults with errors the caller sees.',
    projectDir: 'security-silent-math-failures',
    docsSlug: 'academy/security-silent-math-failures',
    preferredFile: 'src/lib.rs',
    expectedMethods: Object.freeze([]),
    primaryAction: 'import',
    completionMode: 'manual',
    portalFindings: Object.freeze([
      Object.freeze({ id: 773, title: 'Silent Handling Of Failures In Mathematical Operations With unwrap_or(0) Can Corrupt The Protocol State', severity: 'High', protocol: 'OctoLend', auditor: 'Runtime Verification' }),
    ]),
    objectives: Object.freeze([
      'Find arithmetic whose failure is replaced by a default value.',
      'Return a contract error instead, so the whole call fails and nothing is written.',
      'Test the edges: more than the balance, and a value that would overflow.',
    ]),
    sections: Object.freeze([
      Object.freeze({
        title: '1. Load the lesson project',
        body: 'Open the course material. src/lib.rs is a vault that tracks balances and a total with checked arithmetic, followed by unwrap_or(0).',
        action: 'Open Course Material',
      }),
      Object.freeze({
        title: '2. Run the tests',
        body: 'Bob withdraws 1 000 with a balance of 10, and the call succeeds. A deposit that overflows resets the balance to zero.',
        action: 'Run Unit Tests',
      }),
      Object.freeze({
        title: '3. Make failures visible',
        body: 'Check the balance before withdrawing, and turn every None from checked arithmetic into an Error with ok_or(...)?. All three tests should pass.',
        action: 'Run Unit Tests',
      }),
    ]),
    practice: Object.freeze([
      'Make all three tests pass without editing src/test.rs.',
      'Search your own contracts for unwrap_or(0) and unwrap_or_default() on arithmetic.',
      'Read the portal finding: which of its examples would stop interest from accruing?',
    ]),
  }),
  'playground-to-production': Object.freeze({
    id: 'playground-to-production',
    icon: 10,
    number: 12,
    title: 'From Playground to Production',
    course: 'Production',
    level: 'Advanced',
    summary: 'Let\'s build something useful and look at an end-to-end workflow for preparing a contract for users: optimize WASM size, deploy to testnet, invoke functions, profile resource usage, handle common CLI/SDK issues, and create a final project that can extend into a real dApp.',
    unavailable: true,
  }),
});
const ACADEMY_LESSON_ORDER = Object.freeze([
  'foundations-hello-world',
  'ai-assisted-development',
  'agentic-ai-mcp',
  'soroban-state-storage-types',
  'authorization-auth-systems',
  'openzeppelin-token',
  'events-errors-ux',
  'testing-soroban-contracts',
  'security-missing-admin-auth',
  'security-reinitialization',
  'security-silent-math-failures',
  'playground-to-production',
]);
const ACTIVE_ACADEMY_LESSON_ID = 'foundations-hello-world';
let activeAcademyLessonId = ACTIVE_ACADEMY_LESSON_ID;

let workspaces = [];
let activeWorkspaceId = null;
let files = {};
let currentFile = null;
let isLoadingFile = false;
let tabsInitialized = false;
let openTabs = new Set();
let isApplyingMcpUpdate = false;
let isPublishingMcpSnapshot = false;
let mcpPublishTimer = null;
let mcpHeartbeatTimer = null;
let mcpPollTimer = null;
let mcpLastSeq = 0;
// The files of each shared workspace as the server has them, as far as this page knows: what an
// agent's edits and the user's both start from.
const mcpServerFiles = new Map();
// What agents' edits lost to the user's, by workspace, until the server has been told.
const mcpNotApplied = new Map();
// Names this page to the server. A reloaded page is a new one.
const mcpSessionId = `mcp-session-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
let mcpLastSyncAt = null;
