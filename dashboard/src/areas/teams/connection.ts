import type { Role as MyRole } from '../../api/access'
import type { Role, SsoConnection } from '../../api/schema'
import { mayGive } from './permissions'

export const domainsIn = (text: string) => text.split(/[\s,]+/).filter(Boolean)

const NAMES = {
  oidc: ['issuer', 'client_id', 'client_secret'],
  saml: ['metadata', 'idp_issuer', 'idp_sign_in_url', 'idp_certificates'],
}

/** The settings to send. An empty field keeps what is saved. */
export function filledIn(
  form: FormData,
  kind: SsoConnection['kind'],
  old: Record<string, string>,
): Record<string, string> {
  const settings: Record<string, string> = {}
  for (const name of NAMES[kind]) {
    const value = String(form.get(name) ?? '').trim()
    if (value && value !== old[name]) settings[name] = value
  }
  return settings
}

/** Roles that a group of the company may give. The server refuses the others. */
export const rolesForGroups = (roles: Role[], mine: MyRole[], team_id: string) =>
  roles.filter(
    (role) => !role.permissions.includes('*') && mayGive(mine, role.permissions, { team_id }),
  )
