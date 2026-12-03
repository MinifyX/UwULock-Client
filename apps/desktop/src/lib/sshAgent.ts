/**
 * UwULock's SSH agent (src-tauri/src/ssh_agent, docs/ssh-agent.md): the
 * settings, and the dialog's side of a signature somebody asks for. Rust
 * keeps the keys; the page only learns names and fingerprints.
 */

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export type SshAgentSettings = {
  enabled: boolean;
  /** Answer requests through a forwarded agent (ssh -A), always asked. */
  forwarding: boolean;
  /** SSH_AUTH_SOCK for every program of the user. */
  environment: boolean;
  /** Fingerprints of keys not offered. */
  hidden: string[];
};

export type SshKeySource = 'vault' | 'uwussh';

export type SshAgentStatus = {
  settings: SshAgentSettings;
  platform: 'unix' | 'windows' | 'none';
  active: boolean;
  /** The socket's path or the pipe's name. */
  address: string | null;
  problem: string | null;
  keys: { name: string; fingerprint: string; source: SshKeySource; offered: boolean }[];
  locked: boolean;
  grants: { id: number; keyName: string; target: string; client: string; minutesLeft: number }[];
  /** The line that points a shell at the agent. */
  shell: string | null;
  /** Where SSH_AUTH_SOCK is set for every program. */
  environmentTarget: string | null;
  /** The ssh config from UwUSSH's hosts; null without UwUSSH's space. */
  config: {
    path: string;
    hosts: number;
    written: boolean;
    included: boolean;
    includeLine: string;
  } | null;
};

export type SshAgentRequest = {
  id: number;
  /** `unlock`: something asked while the vault was locked. */
  kind: 'sign' | 'unlock';
  locked: boolean;
  /** "Claude Code", or the asking program. */
  client: string;
  /** The asking process first, then its parents. */
  chain: string[];
  keyName: string;
  fingerprint: string;
  source: SshKeySource | null;
  /** The key's item asks for the master password again. */
  verify: boolean;
  target: 'login' | 'signature' | 'other';
  user: string | null;
  server: { name: string | null; address: string; port: number } | null;
  hostFingerprint: string | null;
  /** The host key came from a session-bind the server signed. */
  hostVerified: boolean;
  namespace: string | null;
  forwarded: boolean;
  canGrant: boolean;
  /** More questions after this one. */
  waiting: number;
};

export type SshAgentAnswer = 'deny' | 'once' | 'grant';

export const sshAgentStatus = () => invoke<SshAgentStatus>('ssh_agent_status');

export const setSshAgent = (settings: SshAgentSettings) =>
  invoke<SshAgentStatus>('set_ssh_agent', { settings });

/** Ends one grant, or all of them without an id. */
export const sshAgentRevoke = (id?: number) =>
  invoke<SshAgentStatus>('ssh_agent_revoke', { id: id ?? null });

export const sshAgentWriteConfig = (include: boolean) =>
  invoke<SshAgentStatus>('ssh_agent_write_config', { include });

export const sshAgentRequest = () => invoke<SshAgentRequest | null>('ssh_agent_request');

export const sshAgentAnswer = (answer: {
  id: number;
  answer: SshAgentAnswer;
  password?: string | null;
}) => invoke<void>('ssh_agent_answer', answer);

/** Calls `onChange` whenever a question comes or goes; returns the unlisten. */
export const onSshAgentRequest = (onChange: () => void) =>
  listen('ssh-agent-request', () => onChange());

/** `name (address)`, with the port when it isn't 22. */
export function serverText(server: { name: string | null; address: string; port: number }) {
  const address = server.port === 22 ? server.address : `${server.address}:${server.port}`;
  return server.name && server.name !== server.address ? `${server.name} (${address})` : address;
}
