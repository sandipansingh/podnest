import type { EnvVar } from '../../api/schema'
import type { Var } from './env-file'

export type Compared = {
  added: Var[]
  /** A secret one counts here too: nobody can see whether its value is the same. */
  replaced: Var[]
  same: Var[]
  /** From a database or a secret store. A paste never cuts that. */
  kept: Var[]
}

/** What a pasted text does to the env vars that are in the same place. */
export function comparePaste(pasted: Var[], there: EnvVar[]): Compared {
  const found: Compared = { added: [], replaced: [], same: [], kept: [] }
  for (const one of pasted) {
    const old = there.find(({ name }) => name === one.name)
    if (!old) found.added.push(one)
    else if (old.store ?? old.database) found.kept.push(one)
    else if (!old.secret && old.value === one.value) found.same.push(one)
    else found.replaced.push(one)
  }
  return found
}
