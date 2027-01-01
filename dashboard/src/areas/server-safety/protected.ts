import type { SafetyReport } from '../../api/schema'

/** Whether Podnest has switched on anything here, or a change waits. The same as on the server. */
export const isProtected = (report: SafetyReport) =>
  report.firewall.on ||
  report.ssh.managed ||
  report.guard.on ||
  report.crowdsec.on ||
  report.updates.automatic ||
  Boolean(report.pending)
