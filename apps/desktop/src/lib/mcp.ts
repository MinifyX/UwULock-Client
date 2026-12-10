/**
 * The MCP server (docs/mcp.md): AI assistants and other MCP clients on this
 * computer reach UwULock over 127.0.0.1 with a token. Off by default. Reading
 * a secret or writing to the vault waits for a yes in `McpRequestDialog`.
 */

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export type McpServer = {
  enabled: boolean;
  /** Whether it is listening right now. */
  running: boolean;
  port: number;
  /** `http://127.0.0.1:<port>/mcp` */
  url: string;
  /** Only while it is on. */
  token: string | null;
  /** Why it isn't listening, e.g. the port is taken. */
  problem: string | null;
  /** This program's path, for the stdio config; null when unknown. */
  command: string | null;
};

export type McpTool =
  'get_username' | 'get_password' | 'get_totp' | 'create_login' | 'update_password';

export type McpRequest = {
  id: number;
  /** The name the client gave itself: unchecked, may be empty. */
  client: string;
  tool: McpTool;
  /** The item's name; for create_login the new one's. */
  item: string | null;
  /** Only for create_login. */
  username: string | null;
  /** create_login: the new address; otherwise the item's first host. */
  uri: string | null;
  /** create_login: the new folder; otherwise the item's. */
  folder: string | null;
  /** A password will be written (never shown here). */
  password: boolean;
  waiting: number;
};

export const mcpServer = () => invoke<McpServer>('mcp_server');

export const setMcpServer = (enabled: boolean) => invoke<McpServer>('set_mcp_server', { enabled });

/** A new token; clients with the old one stop working. */
export const renewMcpServer = () => invoke<McpServer>('mcp_server_renew');

export const mcpRequest = () => invoke<McpRequest | null>('mcp_request');

export const mcpAnswer = (id: number, answer: 'allow' | 'deny') =>
  invoke<void>('mcp_answer', { id, answer });

/** Calls `onChange` whenever a question comes or goes; returns the unlisten. */
export const onMcpRequest = (onChange: () => void) => listen('mcp-request', () => onChange());

/** Claude Desktop and other clients that start a program and talk over stdio. */
export const stdioConfig = (command: string) =>
  JSON.stringify({ mcpServers: { uwulock: { command, args: ['mcp'] } } });

/** Clients that speak Streamable HTTP and can send a header. */
export const httpConfig = (url: string, token: string) =>
  JSON.stringify({
    mcpServers: { uwulock: { type: 'http', url, headers: { Authorization: `Bearer ${token}` } } },
  });
