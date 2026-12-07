import { hostsApi } from '../api/client';
import type { HostOverview, HostProjects, PairingCode, ProjectLink } from '../api/generated/hosts';

export type {
  HostIdentity, HostOverview, HostProjects, LinkSuggestion, LinkableProject, PairingCode, PeerDirection, PeerHost, PeerLinkState,
  PeerLinkStatus, ProjectLink
} from '../api/generated/hosts';

// The Rust server answers typed routes; the desktop app still runs the
// TypeScript server's hidden hosts_* tools.
const typed = () => window.patterm?.runtime === 'browser';
const call = <T>(tool: string, args: Record<string, unknown> = {}) => window.patterm.call(tool, args) as Promise<T>;

export const readHosts = () => typed() ? hostsApi.read() : call<HostOverview>('hosts_get');
export const renameHost = (name: string) => typed() ? hostsApi.rename(name) : call<HostOverview>('hosts_rename', { name });
export const pairHost = (url: string, code: string) => typed() ? hostsApi.pair({ url, code }) : call<HostOverview>('hosts_pair', { url, code });
export const unpairHost = (hostId: string) => typed() ? hostsApi.unpair(hostId) : call<HostOverview>('hosts_unpair', { host_id: hostId });
export const setShowAgents = (hostId: string, show: boolean) => typed() ? hostsApi.showAgents(hostId, show) : call<HostOverview>('hosts_show_agents', { host_id: hostId, show_agents: show });
export const createPairingCode = () => typed() ? hostsApi.createCode() : call<PairingCode>('hosts_code_create');
export const cancelPairingCode = () => typed() ? hostsApi.cancelCode() : call<{ ok: true }>('hosts_code_cancel');
export const readHostProjects = (hostId: string) => typed() ? hostsApi.projects(hostId) : call<HostProjects>('hosts_projects', { host_id: hostId });
export const linkProject = (hostId: string, projectId: string, remoteProjectId: string) => typed()
  ? hostsApi.link(hostId, { project_id: projectId, remote_project_id: remoteProjectId })
  : call<ProjectLink[]>('hosts_link', { host_id: hostId, project_id: projectId, remote_project_id: remoteProjectId });
export const unlinkProject = (hostId: string, projectId: string) => typed() ? hostsApi.unlink(hostId, projectId) : call<ProjectLink[]>('hosts_unlink', { host_id: hostId, project_id: projectId });

// Names an agent or process on a paired host, for labels without room for a
// separate host marker.
export const hostLabel = (name: string, host?: string) => host ? `${name} on ${host}` : name;
