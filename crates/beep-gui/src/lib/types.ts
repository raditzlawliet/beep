export type HttpVersion = "Auto" | "Http1" | "Http2";

export type HttpMethod =
  | "GET"
  | "POST"
  | "PUT"
  | "DELETE"
  | "PATCH"
  | "HEAD"
  | "OPTIONS";

export type Auth =
  | { type: "None" }
  | { type: "Basic"; username: string; password: string }
  | { type: "Bearer"; token: string }
  | { type: "Custom"; value: string };

// --- Core types (matches Rust types::*) ---

export interface HeaderField {
  key: string;
  value: string;
  enabled: boolean;
  auto: boolean;
}

export interface QueryField {
  key: string;
  value: string;
  enabled: boolean;
}

// --- Parser types (matches Rust http_parser::*) ---

export interface ParsedFileVariable {
  key: string;
  value: string;
}

export interface ParsedHeaderField {
  key: string;
  value: string;
  enabled: boolean;
  auto: boolean;
}

export interface ParsedQueryField {
  key: string;
  value: string;
  enabled: boolean;
  is_inline: boolean;
}

export interface ParsedFormField {
  key: string;
  value: string;
  enabled: boolean;
  field_type: string;
  content_type: string | null;
  is_inline: boolean;
}

export interface ParsedRegion {
  start: number;
  end: number;
}

export interface ParsedRequest {
  title: string;
  method: string;
  url: string;
  headers: ParsedHeaderField[];
  query_params: ParsedQueryField[];
  body: string | null;
  body_directive: BodyKind | null;
  form_urlencoded: ParsedFormField[];
  form_multipart: ParsedFormField[];
  multipart_boundary: string | null;
  pre_script: string | null;
  pre_script_external: boolean;
  post_script: string | null;
  post_script_external: boolean;
  http_version: string | null;
  /** Request-level `@key = value` declarations (between `###` and the request line). */
  variables: ParsedFileVariable[];
  /** Request-level `// @prompt name [description]` lines, asked at send. */
  prompts: ParsedPrompt[];
  //
  block_region: ParsedRegion;
  request_line_region: ParsedRegion;
  query_region: ParsedRegion;
  headers_region: ParsedRegion;
  body_region: ParsedRegion;
}

export interface ParsedPrompt {
  name: string;
  description: string | null;
  /** `// @prompt:secret`: masked input, never prefilled. */
  secret: boolean;
}

export type BodyKind =
  | "none"
  | "raw/json"
  | "raw/xml"
  | "raw/html"
  | "raw/text"
  | "form-urlencoded"
  | "form-multipart";

export interface HttpFile {
  variables: ParsedFileVariable[];
  requests: ParsedRequest[];
}

// --- Execution types (matches Rust exec::http::*) ---

export interface Size {
  headers: number;
  body: number;
}

export interface SentRequest {
  url: string;
  method: string;
  headers: [string, string][];
  body: string | null;
  http_version: string;
  size: Size | null;
}

export interface HttpResponse {
  status: number;
  headers: Record<string, string>;
  body: string;
  elapsed_ms: number;
  size: Size;
  body_encoding?: "utf8" | "base64";
}

export interface HttpResult {
  request: SentRequest;
  response: HttpResponse;
  /** Non-fatal notes (e.g. denied $processEnv). */
  warnings?: string[];
}

// --- History types (matches Rust history::*) ---

export interface HistoryEntrySummary {
  id: number;
  method: string;
  url: string;
  status: number | null;
  size: Size | null;
  error: string | null;
  timestamp: string;
  label: string | null;
}

export interface HistoryEntry {
  id: number;
  parsed: ParsedRequest;
  executable: {
    url: string;
    method: HttpMethod;
    http_version: HttpVersion;
    headers: HeaderField[];
    query_params: QueryField[];
    body: any;
  };
  result: HttpResult | null;
  error: string | null;
  timestamp: string;
  label: string | null;
}

// --- App types ---

export interface AppConstants {
  version: string;
  platform: string;
  default_headers: [string, string][];
  dynamic_vars: DynamicVarInfo[];
  /** Secrets use the machine-id encrypted file (no OS secret store). */
  secret_store_weak: boolean;
}

// --- Variable insight (matches Rust context::VarSource, DynamicVarInfo) ---

export type VarScope = "client" | "request" | "file" | "env" | "folder";

export interface VarSource {
  key: string;
  scope: VarScope;
  value: string;
  /** Folder vars / env file path. */
  origin: string | null;
  /** Env var marked `"secret": true` (value from the OS secret store; UI masks it). */
  secret: boolean;
}

export interface DynamicVarInfo {
  name: string;
  usage: string;
  description: string;
}

export interface ProjectNode {
  name: string;
  path: string;
  is_dir: boolean;
  children?: ProjectNode[];
}

// --- Tab types ---

export type TabType = "http-file" | "file" | "env-settings";
export type ViewMode = "code" | "file" | "request";
export type EditorLanguage = "text" | "json" | "html" | "xml" | "http" | "javascript";

export interface Tab {
  id: string;
  type: TabType;
  label: string;
  filePath?: string;
  content: string;
  originalContent?: string;
  diskChanged?: boolean;
  persistent: boolean;
  cursorPos?: number;
  // http-file specific
  viewMode?: ViewMode;
  activeRequestIdx?: number;
  parsedRequests?: ParsedRequest[];
  fileVariables?: ParsedFileVariable[];
  // sub-tab state preservation
  requestFormTab?: string;
  fileOverviewTab?: string;
  lastResult?: HttpResult | null;
  // Timestamp of last activation (for MRU tab switcher ordering)
  lastActiveAt?: number;
  // file tab: editor language (undefined = Plain Text) and whether the user picked it
  language?: EditorLanguage;
  languageManual?: boolean;
  // `.beep` env/vars JSON file tab: "file" = form (default), "code" = JSON text
  beepView?: "code" | "file";
  // env-settings tab: env shown (name null = Default), lookup dir; filePath/content = that env's file
  env?: { dir: string | null; name: string | null; loaded: boolean };
}

/** Env picker entry (matches Rust EnvInfo): name null = Default; files in load order, empty = not created. */
export interface EnvInfo {
  name: string | null;
  files: string[];
}

// --- Helpers ---

export function emptyParsedRequest(): ParsedRequest {
  return {
    title: "Untitled",
    method: "GET",
    url: "https://httpbingo.org/get",
    headers: [],
    query_params: [],
    body: null,
    body_directive: null,
    form_urlencoded: [],
    form_multipart: [],
    multipart_boundary: null,
    pre_script: null,
    pre_script_external: false,
    post_script: null,
    post_script_external: false,
    http_version: null,
    variables: [],
    prompts: [],

    //
    block_region: { start: 0, end: 0 },
    request_line_region: { start: 0, end: 0 },
    query_region: { start: 0, end: 0 },
    headers_region: { start: 0, end: 0 },
    body_region: { start: 0, end: 0 },
  };
}

// Tailwind badge background classes (for use with DaisyUI `badge`)
export function methodBadgeColor(method: HttpMethod): string {
  const map: Record<HttpMethod, string> = {
    GET: "badge-success",
    POST: "badge-warning",
    PUT: "badge-info",
    DELETE: "badge-error",
    PATCH: "badge-accent",
    HEAD: "badge-ghost",
    OPTIONS: "badge-ghost",
  };
  return map[method] || "badge-ghost";
}

// Tailwind text-color classes for inline colored method text
export function methodTextColor(method: HttpMethod): string {
  const map: Record<HttpMethod, string> = {
    GET: "text-success",
    POST: "text-warning",
    PUT: "text-info",
    DELETE: "text-error",
    PATCH: "text-accent",
    HEAD: "text-base-content/70",
    OPTIONS: "text-base-content/50",
  };
  return map[method] || "text-base-content/50";
}

// text-color classes for status codes
export function statusTextColor(status: number | null): string {
  if (status === null) return "text-base-content/50";
  if (status < 200) return "text-base-content/50";
  if (status < 300) return "text-success";
  if (status < 400) return "text-info";
  if (status < 500) return "text-warning";
  return "text-error";
}

// text version of status code
export function statusText(status: number | null): string {
  if (status === null) return "";
  const map: Record<number, string> = {
    200: "OK",
    201: "Created",
    204: "No Content",
    301: "Moved",
    302: "Found",
    304: "Not Modified",
    400: "Bad Request",
    401: "Unauthorized",
    403: "Forbidden",
    404: "Not Found",
    405: "Method Not Allowed",
    408: "Timeout",
    429: "Too Many Requests",
    500: "Internal Server Error",
    502: "Bad Gateway",
    503: "Unavailable",
  };
  return map[status] || "";
}

export function isHttpFile(name: string): boolean {
  const ext = name.split(".").pop()?.toLowerCase();
  return ext === "http" || ext === "rest";
}
