import { z } from "zod";

// Zod compiles validators with eval by default, which the Content Security Policy blocks.
z.config({ jitless: true });

const USER = z.object({
  id: z.string(),
  username: z.string(),
  display_name: z.string(),
  is_admin: z.boolean(),
  disabled: z.boolean(),
  invited: z.boolean(),
  second_factor: z.boolean(),
  /** Whether it signs in at a provider and has no password. */
  external: z.boolean(),
});
const ACCOUNT = USER.extend({
  /** The provider where this account signs in, or nothing for an account with a password. */
  provider: z.string().nullable(),
  recovery_codes: z.number(),
  /** Whether the sign-in rules ask this account for a second factor. */
  required: z.boolean(),
  /** Whether the service has the key that it needs to store a second factor. */
  available: z.boolean(),
  /** Whether an authenticator app is set up. It comes before the email. */
  app: z.boolean(),
  /** The verified address for codes. */
  email: z.string().nullable(),
  /** Whether the service can send email. */
  mail: z.boolean(),
});
/** How the connection to the mail server is encrypted, in the words of the API and of the console. */
export const SECURITY = { tls: "TLS from the start", starttls: "STARTTLS" } as const;
const MAIL_SETTINGS = z.object({
  host: z.string(),
  port: z.number(),
  security: z.enum(["tls", "starttls"]),
  username: z.string().nullable(),
  sender: z.string(),
});
const PROVIDER_SETTINGS = z.object({
  name: z.string(),
  issuer: z.string(),
  client_id: z.string(),
  /** Accounts appear at the first sign-in, not only by invitation. */
  sign_up: z.boolean(),
  checks_factor: z.boolean(),
  groups: z.array(z.object({ name: z.string(), user_group_id: z.string() })),
});
const PROVIDER = PROVIDER_SETTINGS.extend({ id: z.string(), accounts: z.number() });
const PROVIDERS = z.object({
  /** The address that the provider has to know. It is missing without a public address. */
  callback: z.string().nullable(),
  /** Whether the service has the key that it needs to store a secret. */
  ready: z.boolean(),
  items: z.array(PROVIDER),
});
const DIRECTORY_SETTINGS = z.object({
  name: z.string(),
  url: z.string(),
  search_account: z.string(),
  base: z.string(),
  people: z.string(),
  login_attribute: z.string(),
  id_attribute: z.enum(["objectGUID", "entryUUID"]),
  sign_up: z.boolean(),
  groups: PROVIDER_SETTINGS.shape.groups,
});
const DIRECTORY = z.object({
  ready: z.boolean(),
  directory: DIRECTORY_SETTINGS.extend({ id: z.string(), accounts: z.number(), answered_at: z.string() }).nullable(),
});
/** A sign-in that came back from a provider and waits for the person. */
const PENDING_SIGN_IN = z.object({
  /** Goes back with the confirmation, so that it counts only for what this page shows. */
  flow: z.string(),
  provider: z.string(),
  username: z.string(),
  /** The device with the app that waits, or nothing when this browser signs in to the console. */
  device: z.object({ id: z.string(), name: z.string(), address: z.string() }).nullable(),
  /** Whether the account gives up its password for the provider. */
  binds: z.boolean(),
  by: z.enum(["app", "email"]).nullable(),
});
const RECOVERY_CODES = z.object({ recovery_codes: z.array(z.string()) });
const OWN_SESSION = z.object({
  id: z.string(),
  kind: z.enum(["console", "client"]),
  created_at: z.string(),
  expires_at: z.string(),
  current: z.boolean(),
});
/** Which accounts need a second factor, in the words of the API and of the console. */
export const NEEDED = { nobody: "Nobody", administrators: "Administrators", everyone: "Everyone" } as const;
const SIGN_IN_SETTINGS = z.object({ second_factor: z.enum(["nobody", "administrators", "everyone"]) });
/** What a group administrator may do in a user group, in the words of the API and of the console. */
export const RIGHTS = {
  view_members: "See members",
  manage_members: "Manage members",
  assign_devices: "Assign devices",
} as const;
const RIGHT = z.enum(["view_members", "manage_members", "assign_devices"]);
const SESSION = z.object({
  user: USER,
  rights: z.array(RIGHT),
  /** Whether the account has full control of a shared address book. */
  address_books: z.boolean(),
  csrf_token: z.string(),
});
const FURTHER_STEP = z.object({ step: z.literal("code"), by: z.enum(["app", "email"]), reference: z.string() });
const NAMED = z.object({ id: z.string(), name: z.string() });
const USER_GROUP = NAMED.extend({ members_visible: z.boolean(), members: z.number(), manageable: z.boolean() });
const RIGHTS_HOLDER = z.object({ user_id: z.string(), username: z.string(), rights: z.array(RIGHT) });
const DEVICE_GROUP = NAMED.extend({
  devices: z.number(),
  user_groups: z.array(NAMED.extend({ control_role: NAMED.nullable() })),
});
/** What a control role can forbid, in the words of the API and of the console. */
export const ACTIONS = {
  keyboard: "Keyboard and mouse",
  clipboard: "Clipboard",
  file: "Files",
  audio: "Audio",
  camera: "Camera",
  terminal: "Terminal",
  tunnel: "Tunnel",
  restart: "Restart",
  recording: "Recording",
  block_input: "Block the input of the device",
  settings: "Change settings",
  privacy_mode: "Privacy mode",
  remote_printer: "Printer",
} as const;
const ACTION = z.enum(Object.keys(ACTIONS) as [keyof typeof ACTIONS]);
const CONTROL_ROLE = NAMED.extend({ forbidden: z.array(ACTION) });
const CONNECTION = z.object({
  id: z.string(),
  decided_at: z.string(),
  user: z.string().nullable(),
  device: z.string(),
  address: z.string(),
  connection_type: z.enum(["desktop", "file_transfer", "port_forward", "rdp", "camera", "terminal"]).nullable(),
  reason: z.enum(["owner", "role", "signed_out", "unknown_device", "device_disabled", "role_forbids", "no_grant"]),
  roles: z.array(z.string()),
  state: z.enum(["refused", "allowed", "reached", "not_authorized", "started", "ended"]),
  started_at: z.string().nullable(),
  ended_at: z.string().nullable(),
  disconnect: z.enum(["waiting", "confirmed", "expired"]).nullable(),
  notes: z.array(z.object({ author: z.string(), text: z.string(), changed_at: z.string() })),
});
const FILE_EVENT = z.object({
  id: z.number(),
  at: z.string(),
  device: z.string(),
  user: z.string().nullable(),
  direction: z.enum(["from_device", "to_device"]),
  path: z.string(),
  file_count: z.number(),
  files: z.array(z.tuple([z.string(), z.number()])),
  session_ended_at: z.string().nullable(),
});
const ALARM = z.object({
  id: z.number(),
  first_at: z.string(),
  last_at: z.string(),
  count: z.number(),
  device: z.string(),
  kind: z.enum([
    "address_not_allowed",
    "id_not_allowed",
    "thirty_attempts",
    "six_attempts_in_a_minute",
    "attempts_from_one_network",
    "terminal_sign_in_attempts",
    "parallel_terminal_sign_ins",
    "outside_the_session",
    "unknown",
  ]),
  peer_id: z.string(),
  peer_name: z.string(),
  address: z.string(),
  message: z.string(),
});
const AUDIT_EVENT = z.object({
  id: z.number(),
  at: z.string(),
  actor: z.string(),
  action: z.string(),
  target: z.string(),
  changes: z.unknown(),
});
const RETENTION = z.object({ days: z.number() });
const CHANNEL = z.enum(["stable", "beta", "preview"]);
const SIMPLE_MODE = z.enum(["automatic", "approval", "manual", "security_only", "disabled"]);
const MODE = z.enum([...SIMPLE_MODE.options, "scheduled", "staged", "pinned"]);
const UPDATE_POLICY = z.object({
  channel: CHANNEL,
  rule: z.discriminatedUnion("mode", [
    z.object({ mode: SIMPLE_MODE }),
    /** The days count from Monday as 1. The times are in UTC. */
    z.object({ mode: z.literal("scheduled"), days: z.array(z.number()), from: z.string(), to: z.string() }),
    z.object({
      mode: z.literal("staged"),
      pilot_group_id: z.string(),
      percent: z.number(),
      max_failures: z.number(),
    }),
    z.object({ mode: z.literal("pinned"), version: z.string() }),
  ]),
});
const ASSIGNED_POLICY = z.object({ policy: UPDATE_POLICY.nullable() });
const EXPECTED = z.object({ version: z.string().nullable() });
const INSTALLED = z.object({
  id: z.string(),
  rustdesk_id: z.string(),
  os: z.string(),
  device_group: z.string().nullable(),
  version: z.string(),
  state: z.enum(["current", "outdated", "unknown"]),
  mode: MODE,
  source: z.enum(["device", "device_group", "global"]),
  last_seen_at: z.string(),
});
const VERSION = z.object({ version: z.string(), devices: z.number(), outdated: z.number() });
const RELEASE = z.object({
  version: z.string(),
  channel: z.enum(["stable", "beta", "preview"]),
  manifest: z.object({ security: z.boolean() }),
  added_at: z.string(),
  approved: z.boolean(),
  paused: z.boolean(),
  /** The newest signed list no longer names it. */
  withdrawn: z.boolean(),
  installed: z.number(),
  failed: z.number(),
});
const SERVER_RUN = z.object({
  id: z.string(),
  version: z.string(),
  step: z.enum(["check_space", "fetch", "back_up", "test_backup", "replace", "check_health", "go_back"]),
  /** Null while the update runs. */
  outcome: z.enum(["installed", "failed", "recovered", "not_recovered"]).nullable(),
  reason: z.string().nullable(),
  started_at: z.string(),
});
const SERVER_STATUS = z.discriminatedUnion("helper", [
  z.object({ helper: z.literal(false) }),
  z.object({ helper: z.literal(true), version: z.string(), run: SERVER_RUN.nullable() }),
]);
/** The days count from Monday as 1. The times are those of the time zone. */
const SERVER_WINDOW = z.object({
  window: z.object({ days: z.array(z.number()), from: z.string(), to: z.string(), time_zone: z.string() }).nullable(),
  open: z.boolean(),
});
const SERVER_PLAN = z.object({ version: z.string(), lasting_changes: z.boolean() });
const UPDATE_RESULT = z.object({
  rustdesk_id: z.string(),
  version: z.string(),
  failed: z.boolean(),
  reason: z.string(),
  at: z.string(),
});
const VERSION_CHANGE = z.object({
  id: z.number(),
  at: z.string(),
  device: z.string(),
  version: z.string(),
  previous: z.string().nullable(),
});
const DEVICE = z.object({
  id: z.string(),
  rustdesk_id: z.string(),
  owner: z.string(),
  device_group: NAMED.nullable(),
  hostname: z.string().nullable(),
  os: z.string().nullable(),
  stale: z.boolean(),
  enrolled: z.boolean(),
  disabled: z.boolean(),
});
const OPTIONS = z.record(z.string(), z.string());
const STRATEGY = NAMED.extend({ revision: z.number(), options: OPTIONS });
const REVISION = z.object({
  revision: z.number(),
  options: OPTIONS,
  copied_from: z.number().nullable(),
  created_by: z.string(),
  created_at: z.string(),
});
/** An option takes one of the values, a number between two limits, or any text. */
const OPTION = z.object({
  name: z.string(),
  values: z.array(z.string()).optional(),
  min: z.number().optional(),
  max: z.number().optional(),
});
const ASSIGNED = z.object({ strategy: NAMED.nullable() });
const DEVICE_STRATEGY = z.object({
  source: z.enum(["device", "user", "device_group"]).nullable(),
  strategy: STRATEGY.nullable(),
  /** Whether the delivery is about the strategy as it is now. */
  current: z.boolean(),
  delivery: z
    .object({
      revision: z.number(),
      offered_at: z.string(),
      applied_revision: z.number().nullable(),
      applied_at: z.string().nullable(),
      rejected: z.array(z.string()),
    })
    .nullable(),
});
/** The state of a change of the ID, in the words of the API and of the console. */
export const ID_STATES = { waiting: "Waiting", done: "Done", refused: "Refused", expired: "Expired" } as const;
const ID_CHANGE = z.object({
  number: z.number(),
  old_id: z.string(),
  new_id: z.string(),
  state: z.enum(["waiting", "done", "refused", "expired"]),
  requested_by: z.string(),
  requested_at: z.string(),
  expires_at: z.string(),
});
const DEVICE_IDS = z.object({
  waiting: ID_CHANGE.nullable(),
  /** IDs that the device gave up. No other device gets one of them. */
  former: z.array(z.string()),
  changes: z.array(ID_CHANGE),
});
const ADDRESS_BOOK = NAMED.extend({
  /** Null when this administrator may not see the name. */
  owner: z.string().nullable(),
  entries: z.number(),
  shares: z.number(),
  saved_passwords: z.number(),
  /** Those that accounts without access have got. */
  known_passwords: z.number(),
});
const SAVED_PASSWORDS = z.object({
  personal: z.boolean(),
  shared: z.boolean(),
  personal_saved: z.number(),
  shared_saved: z.number(),
  /** Whether the service has a key to save them with. */
  available: z.boolean(),
});
const BOOK_PASSWORD = z.object({
  /** Null for the password of the whole book. */
  device: z.string().nullable(),
  alias: z.string(),
  changed_at: z.string(),
  known_by: z.array(z.string()),
  /** How many more accounts know it, whose names this administrator may not see. */
  known_by_others: z.number(),
});
/** What a share allows, in the words of the API and of the console. */
export const RULES = { read: "Read", write: "Read and write", full: "Full control" } as const;
const RULE = z.enum(["read", "write", "full"]);
const SHARE = NAMED.extend({ kind: z.enum(["user", "user_group", "everyone"]), rule: RULE });
const SHARES = z.object({
  total: z.number(),
  items: z.array(SHARE),
  /** How many more there are, whose names this administrator may not see. */
  others: z.number(),
});
/** What an API token may do, in the words of the API and of the console. */
export const SCOPES = {
  enroll: "Enroll devices",
  assign: "Assign owner and device group",
  address_books: "Add devices to address books",
} as const;
export const SCOPE = z.enum(["enroll", "assign", "address_books"]);
const TOKEN = NAMED.extend({
  scopes: z.array(SCOPE),
  created_by: z.string(),
  expires_at: z.string(),
  last_used_at: z.string().nullable(),
  state: z.enum(["active", "expired", "revoked", "suspended"]),
});
const INVITE = z.object({ invite_code: z.string() });
const ERROR = z.object({ error: z.string() });

export type User = z.infer<typeof USER>;
export type Provider = z.infer<typeof PROVIDER>;
export type Directory = NonNullable<z.infer<typeof DIRECTORY>["directory"]>;
export type PendingSignIn = z.infer<typeof PENDING_SIGN_IN>;
export type Account = z.infer<typeof ACCOUNT>;
export type Needed = z.infer<typeof SIGN_IN_SETTINGS>["second_factor"];
export type FurtherStep = z.infer<typeof FURTHER_STEP>;
export type MailSettings = z.infer<typeof MAIL_SETTINGS>;
export type Right = z.infer<typeof RIGHT>;
export type Session = User & { rights: Right[]; address_books: boolean };
export type UserGroup = z.infer<typeof USER_GROUP>;
export type RightsHolder = z.infer<typeof RIGHTS_HOLDER>;
export type DeviceGroup = z.infer<typeof DEVICE_GROUP>;
export type Device = z.infer<typeof DEVICE>;
export type Action = z.infer<typeof ACTION>;
export type ControlRole = z.infer<typeof CONTROL_ROLE>;
export type Connection = z.infer<typeof CONNECTION>;
export type FileEvent = z.infer<typeof FILE_EVENT>;
export type Alarm = z.infer<typeof ALARM>;
export type LogName = "connections" | "files" | "alarms" | "audit" | "updates/history";
export type UpdateMode = z.infer<typeof MODE>;
export type UpdatePolicy = z.infer<typeof UPDATE_POLICY>;
/** The path of what an update policy belongs to. All devices have no path of their own. */
export type PolicyTarget = `/${"devices" | "device-groups"}/${string}` | typeof ALL_DEVICES;
export const ALL_DEVICES = "";
/** Empty parts are not used. */
export type InstalledFilter = Record<"device" | "os" | "version" | "device_group_id" | "state", string>;
export type Release = z.infer<typeof RELEASE>;
export type ServerRun = z.infer<typeof SERVER_RUN>;
export type ServerPlan = z.infer<typeof SERVER_PLAN>;
export type ServerWindow = z.infer<typeof SERVER_WINDOW>["window"];
/** Resuming also forgets the failures, so that these devices try again. */
export type ReleaseChange = { approved: boolean } | { paused: boolean };
export type Page<T> = { total: number; items: T[] };
export type Strategy = z.infer<typeof STRATEGY>;
export type Option = z.infer<typeof OPTION>;
export type DeviceStrategy = z.infer<typeof DEVICE_STRATEGY>;
/** The path of what a strategy is assigned to. */
export type StrategyTarget = `${"devices" | "users" | "device-groups"}/${string}`;
export type AddressBook = z.infer<typeof ADDRESS_BOOK>;
export type Rule = z.infer<typeof RULE>;
export type Scope = z.infer<typeof SCOPE>;
export type Token = z.infer<typeof TOKEN>;
export type ShareTarget = { username: string } | { user_group_id: string } | { everyone: true };
export const PAGE_SIZE = 50;

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

/** Every change must carry this token. It is known once the session has been read. */
let csrfToken = "";

async function call(method: string, path: string, body?: unknown): Promise<unknown> {
  const response = await fetch(`/admin/v1${path}`, {
    method,
    headers: { "Content-Type": "application/json", "X-CSRF-Token": csrfToken },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  if (response.ok) {
    return text === "" ? undefined : JSON.parse(text);
  }
  throw new ApiError(response.status, errorText(text) ?? `The server answered with status ${response.status}`);
}

/** The reason in an error reply. A proxy may answer with something that is not JSON. */
function errorText(text: string): string | undefined {
  try {
    return ERROR.safeParse(JSON.parse(text)).data?.error;
  } catch {
    return undefined;
  }
}

function openSession(reply: unknown): Session {
  const session = SESSION.parse(reply);
  csrfToken = session.csrf_token;
  return { ...session.user, rights: session.rights, address_books: session.address_books };
}

async function readPage<T>(path: string, item: z.ZodType<T>, page: number, filter = ""): Promise<Page<T>> {
  const schema = z.object({ total: z.number(), items: z.array(item) });
  return schema.parse(await call("GET", `${path}?page=${page}&page_size=${PAGE_SIZE}${filter}`));
}

const logFilter = (wanted: string) => (wanted ? `&device=${encodeURIComponent(wanted)}` : "");
const readLog =
  <T>(name: LogName, item: z.ZodType<T>) =>
  (page: number, wanted: string) =>
    readPage(`/${name}`, item, page, logFilter(wanted));

/** The address of the file with all rows of a log. */
export const logFile = (name: LogName, wanted: string) => `/admin/v1/${name}.csv?${logFilter(wanted)}`;

/** All pages, for lists to choose from. */
async function readAll<T>(path: string, item: z.ZodType<T>): Promise<T[]> {
  const items: T[] = [];
  for (let page = 1; ; page++) {
    const next = await readPage(path, item, page);
    items.push(...next.items);
    if (next.items.length === 0 || items.length >= next.total) {
      return items;
    }
  }
}

async function findUser(username: string): Promise<string> {
  const reply = await call("GET", `/users?username=${encodeURIComponent(username)}`);
  const [user] = z.object({ items: z.array(USER) }).parse(reply).items;
  if (!user) {
    throw new Error("There is no account with this user name");
  }
  return user.id;
}

export const api = {
  setupRequired: async () => z.object({ required: z.boolean() }).parse(await call("GET", "/setup")).required,
  setUp: (input: { code: string; username: string; password: string }) => call("POST", "/setup", input),
  acceptInvite: (input: { code: string; password: string }) => call("POST", "/invites/accept", input),
  session: async () => openSession(await call("GET", "/session")),
  /** Opens a session, or returns the further step that is still missing. */
  signIn: async (input: { username: string; password: string }) => {
    const reply = await call("POST", "/session", input);
    const further = FURTHER_STEP.safeParse(reply);
    if (further.success) {
      return further.data;
    }
    openSession(reply);
  },
  finishSignIn: async (input: { reference: string; code: string }) =>
    openSession(await call("POST", "/session/code", input)),
  /** The names of the providers for the sign-in page. */
  providerNames: async () => z.array(z.string()).parse(await call("GET", "/oidc")),
  /** Leaves this page for the provider. `fresh` names one that has to ask for the password again. */
  startWithProvider: async (input: { provider: string } | { invite: string } | { fresh: string }) =>
    window.location.assign(z.object({ url: z.url() }).parse(await call("POST", "/oidc/start", input)).url),
  pendingSignIn: async () => PENDING_SIGN_IN.parse(await call("GET", "/oidc/pending")),
  openWithProvider: async (flow: string, code?: string) =>
    openSession(await call("POST", "/oidc/confirm", { flow, code })),
  confirmDevice: (flow: string, code?: string) => call("POST", "/oidc/confirm", { flow, code }),
  cancelProvider: () => call("DELETE", "/oidc/pending"),
  /** The provider or directory that the invited person has to use, or nothing for a password. */
  lookAtInvite: async (code: string) =>
    z
      .object({ provider: z.string().nullable(), directory: z.boolean() })
      .parse(await call("POST", "/invites/look", { code })),
  acceptWithDirectory: (input: { code: string; username: string; password: string }) =>
    call("POST", "/invites/directory", input),
  signOut: () => call("DELETE", "/session"),
  account: async () => ACCOUNT.parse(await call("GET", "/me")),
  startSecondFactor: async (password: string) =>
    z.object({ key: z.string(), uri: z.string() }).parse(await call("POST", "/me/second-factor", { password })),
  confirmSecondFactor: async (code: string) =>
    RECOVERY_CODES.parse(await call("POST", "/me/second-factor/confirm", { code })).recovery_codes,
  replaceRecoveryCodes: async (password: string) =>
    RECOVERY_CODES.parse(await call("POST", "/me/recovery-codes", { password })).recovery_codes,
  removeSecondFactor: (password: string) => call("DELETE", "/me/second-factor", { password }),
  /** Sends a code to the address and returns the reference for it. */
  askEmail: async (input: { password: string; address: string }) =>
    z.object({ reference: z.string() }).parse(await call("POST", "/me/email", input)).reference,
  confirmEmail: (input: { reference: string; code: string }) => call("POST", "/me/email/confirm", input),
  removeEmail: (password: string) => call("DELETE", "/me/email", { password }),
  ownSessions: async () => z.object({ items: z.array(OWN_SESSION) }).parse(await call("GET", "/me/sessions")).items,
  endOwnSession: (id: string) => call("DELETE", `/me/sessions/${id}`),
  signInSettings: async () => SIGN_IN_SETTINGS.parse(await call("GET", "/sign-in-settings")),
  setSignInSettings: (second_factor: Needed) => call("PUT", "/sign-in-settings", { second_factor }),
  mailSettings: async () => MAIL_SETTINGS.nullable().parse(await call("GET", "/mail")),
  saveMailSettings: (input: Omit<MailSettings, "username"> & { username?: string; password?: string }) =>
    call("PUT", "/mail", input),
  testMail: (to: string) => call("POST", "/mail/test", { to }),
  providers: async () => PROVIDERS.parse(await call("GET", "/providers")),
  saveProvider: (id: string | undefined, input: z.infer<typeof PROVIDER_SETTINGS> & { secret?: string }) =>
    id === undefined ? call("POST", "/providers", input) : call("PUT", `/providers/${id}`, input),
  deleteProvider: (id: string) => call("DELETE", `/providers/${id}`),
  directory: async () => DIRECTORY.parse(await call("GET", "/directory")),
  saveDirectory: (input: z.infer<typeof DIRECTORY_SETTINGS> & { password?: string }) =>
    call("PUT", "/directory", input),
  deleteDirectory: () => call("DELETE", "/directory"),
  inviteToProvider: async (id: string, provider_id: string) =>
    INVITE.parse(await call("POST", `/users/${id}/provider`, { provider_id })).invite_code,
  resetSecondFactor: (id: string) => call("DELETE", `/users/${id}/second-factor`),
  users: (page: number) => readPage("/users", USER.extend({ manageable: z.boolean() }), page),
  invite: async (input: { username: string; display_name?: string; is_admin: boolean; user_group_id?: string }) =>
    INVITE.parse(await call("POST", "/users", input)).invite_code,
  inviteAgain: async (id: string) => INVITE.parse(await call("POST", `/users/${id}/invite`)).invite_code,
  setDisabled: (id: string, disabled: boolean) => call("PATCH", `/users/${id}`, { disabled }),
  endSessions: (id: string) => call("DELETE", `/users/${id}/sessions`),

  userGroups: (page: number) => readPage("/user-groups", USER_GROUP, page),
  allUserGroups: () => readAll("/user-groups", USER_GROUP),
  createUserGroup: (name: string) => call("POST", "/user-groups", { name }),
  changeUserGroup: (id: string, change: { name?: string; members_visible?: boolean }) =>
    call("PATCH", `/user-groups/${id}`, change),
  deleteUserGroup: (id: string) => call("DELETE", `/user-groups/${id}`),
  members: (id: string, page: number) => readPage(`/user-groups/${id}/members`, USER, page),
  addMember: async (id: string, username: string) =>
    call("PUT", `/user-groups/${id}/members/${await findUser(username)}`),
  removeMember: (id: string, user: string) => call("DELETE", `/user-groups/${id}/members/${user}`),
  rights: async (id: string) =>
    z.object({ items: z.array(RIGHTS_HOLDER) }).parse(await call("GET", `/user-groups/${id}/rights`)).items,
  setRights: (id: string, user: string, rights: Right[]) =>
    call("PUT", `/user-groups/${id}/rights/${user}`, { rights }),
  addAdministrator: async (id: string, username: string) =>
    call("PUT", `/user-groups/${id}/rights/${await findUser(username)}`, { rights: ["view_members"] }),

  deviceGroups: (page: number) => readPage("/device-groups", DEVICE_GROUP, page),
  allDeviceGroups: () => readAll("/device-groups", DEVICE_GROUP),
  createDeviceGroup: (name: string) => call("POST", "/device-groups", { name }),
  renameDeviceGroup: (id: string, name: string) => call("PATCH", `/device-groups/${id}`, { name }),
  deleteDeviceGroup: (id: string) => call("DELETE", `/device-groups/${id}`),
  setAccess: (id: string, userGroup: string, allowed: boolean) =>
    call(allowed ? "PUT" : "DELETE", `/device-groups/${id}/user-groups/${userGroup}`),
  setControlRole: (id: string, userGroup: string, role: string | null) =>
    call("PUT", `/device-groups/${id}/user-groups/${userGroup}/control-role`, { control_role_id: role }),

  controlRoles: (page: number) => readPage("/control-roles", CONTROL_ROLE, page),
  allControlRoles: () => readAll("/control-roles", CONTROL_ROLE),
  /** A new role allows nothing but watching. */
  createControlRole: (name: string) => call("POST", "/control-roles", { name, forbidden: ACTION.options }),
  changeControlRole: (id: string, role: { name: string; forbidden: Action[] }) =>
    call("PATCH", `/control-roles/${id}`, role),
  deleteControlRole: (id: string) => call("DELETE", `/control-roles/${id}`),

  strategies: (page: number) => readPage("/strategies", STRATEGY, page),
  allStrategies: () => readAll("/strategies", STRATEGY),
  strategyOptions: async () =>
    z.object({ items: z.array(OPTION) }).parse(await call("GET", "/strategies/options")).items,
  createStrategy: (name: string) => call("POST", "/strategies", { name, options: {} }),
  changeStrategy: (id: string, strategy: { name: string; options: Record<string, string> }) =>
    call("PUT", `/strategies/${id}`, strategy),
  deleteStrategy: (id: string) => call("DELETE", `/strategies/${id}`),
  revisions: (id: string, page: number) => readPage(`/strategies/${id}/revisions`, REVISION, page),
  rollBack: (id: string, revision: number) => call("POST", `/strategies/${id}/rollback`, { revision }),
  assignedStrategy: async (target: StrategyTarget) => ASSIGNED.parse(await call("GET", `/${target}/strategy`)).strategy,
  deviceStrategy: async (id: string) => DEVICE_STRATEGY.parse(await call("GET", `/devices/${id}/strategy`)),
  assignStrategy: (target: StrategyTarget, strategy: string | null) =>
    call("PUT", `/${target}/strategy`, { strategy_id: strategy }),
  connections: readLog("connections", CONNECTION),
  files: readLog("files", FILE_EVENT),
  alarms: readLog("alarms", ALARM),
  audit: readLog("audit", AUDIT_EVENT),
  writeNote: (id: string, text: string) => call("PUT", `/connections/${id}/note`, { text }),
  disconnect: (id: string) => call("POST", `/connections/${id}/disconnect`),
  updatePolicy: async (target: PolicyTarget) => ASSIGNED_POLICY.parse(await call("GET", `${target}/update-policy`)),
  setUpdatePolicy: (target: PolicyTarget, policy: UpdatePolicy | null) =>
    call("PUT", `${target}/update-policy`, { policy }),
  expectedVersion: async () => EXPECTED.parse(await call("GET", "/updates/expected")),
  expectVersion: (version: string | null) => call("PUT", "/updates/expected", { version }),
  versions: (page: number) => readPage("/updates/versions", VERSION, page),
  installedVersions: (page: number, filter: InstalledFilter) => {
    const parts = Object.entries(filter).filter(([, value]) => value.trim());
    const text = parts.map(([name, value]) => `&${name}=${encodeURIComponent(value.trim())}`).join("");
    return readPage("/updates/devices", INSTALLED, page, text);
  },
  releases: (page: number) => readPage("/updates/releases", RELEASE, page),
  serverStatus: async () => SERVER_STATUS.parse(await call("GET", "/updates/server")),
  checkServerUpdate: async (version: string) =>
    SERVER_PLAN.parse(await call("POST", "/updates/server/check", { version })),
  /** The reason is only for an update outside of the maintenance window. */
  updateServer: (version: string, accept_lasting_changes: boolean, outside_window?: string) =>
    call("POST", "/updates/server", { version, accept_lasting_changes, outside_window }),
  serverWindow: async () => SERVER_WINDOW.parse(await call("GET", "/updates/server/window")),
  setServerWindow: (window: ServerWindow) => call("PUT", "/updates/server/window", { window }),
  recoverServer: (id: string) => call("POST", "/updates/server/recover", { id }),
  addRelease: (version: string) => call("POST", "/updates/releases", { version }),
  /** Withdraws the releases that the bundle in the update folder no longer names. */
  refreshReleases: () => call("POST", "/updates/metadata"),
  changeRelease: (version: string, change: ReleaseChange) =>
    call("PATCH", `/updates/releases/${encodeURIComponent(version)}`, change),
  updateResults: (page: number, onlyFailed: boolean) =>
    readPage("/updates/results", UPDATE_RESULT, page, onlyFailed ? "&failed=true" : ""),
  startUpdate: (id: string, version: string) => call("POST", `/devices/${id}/update`, { version }),
  versionHistory: readLog("updates/history", VERSION_CHANGE),
  retention: async () => RETENTION.parse(await call("GET", "/log-retention")),
  setRetention: (days: string) => call("PUT", "/log-retention", { days: Number(days) }),

  devices: (page: number) => readPage("/devices", DEVICE, page),
  assignDevice: (id: string, group: string | null) => call("PATCH", `/devices/${id}`, { device_group_id: group }),
  disableDevice: (id: string, disabled: boolean) => call("PATCH", `/devices/${id}`, { disabled }),
  deviceIds: async (id: string) => DEVICE_IDS.parse(await call("GET", `/devices/${id}/ids`)),
  changeDeviceId: (id: string, newId: string) => call("POST", `/devices/${id}/ids`, { id: newId }),
  freeDeviceId: (id: string, former: string) => call("DELETE", `/devices/${id}/ids/${encodeURIComponent(former)}`),
  changeOwner: async (id: string, username: string) =>
    call("PATCH", `/devices/${id}`, { owner_id: await findUser(username) }),

  addressBooks: (page: number) => readPage("/address-books", ADDRESS_BOOK, page),
  createAddressBook: (name: string) => call("POST", "/address-books", { name }),
  changeAddressBook: (id: string, change: { name: string } | { owner: string }) =>
    call("PATCH", `/address-books/${id}`, change),
  deleteAddressBook: (id: string) => call("DELETE", `/address-books/${id}`),
  savedPasswords: async () => SAVED_PASSWORDS.parse(await call("GET", "/saved-passwords")),
  allowSavedPasswords: (input: { personal: boolean; shared: boolean; delete_saved: boolean }) =>
    call("PUT", "/saved-passwords", input),
  bookPasswords: (id: string, page: number) => readPage(`/address-books/${id}/passwords`, BOOK_PASSWORD, page),
  setBookPassword: (id: string, password: string) => call("PUT", `/address-books/${id}/password`, { password }),
  removeBookPassword: (id: string) => call("DELETE", `/address-books/${id}/password`),
  shares: async (id: string, page: number) =>
    SHARES.parse(await call("GET", `/address-books/${id}/shares?page=${page}&page_size=${PAGE_SIZE}`)),
  addShare: (id: string, target: ShareTarget) =>
    call("PUT", `/address-books/${id}/shares`, { ...target, rule: "read" }),
  changeShare: (id: string, share: string, rule: Rule) =>
    call("PATCH", `/address-books/${id}/shares/${share}`, { rule }),
  removeShare: (id: string, share: string) => call("DELETE", `/address-books/${id}/shares/${share}`),

  tokens: (page: number) => readPage("/tokens", TOKEN, page),
  createToken: async (input: { name: string; scopes: Scope[]; days: number }) =>
    z.object({ token: z.string() }).parse(await call("POST", "/tokens", input)).token,
  revokeToken: (id: string) => call("DELETE", `/tokens/${id}`),
};
