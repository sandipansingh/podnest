import { useMutation } from '@tanstack/react-query'
import { Confirm } from '../../ui/changes'
import { warningsOf } from '../copies/plan'
import { Warnings } from '../copies/Warnings'

type Options<Value> = {
  /** Sends the change, or with `plan` only asks what it would do. */
  send: (value: Value, plan: boolean) => Promise<unknown>
  /** The question, such as `Open these ports?` */
  title: string
  /** The button that does it. */
  action: string
  done: (answer: unknown) => unknown
}

/** For a risky change: shows first what the server says about it, if it says something. */
export function useAskFirst<Value>({ send, title, action, done }: Options<Value>) {
  // `gcTime` forgets the value, because it can be a file with passwords.
  const take = useMutation({
    gcTime: 0,
    mutationFn: (value: Value) => send(value, false),
    onSuccess: done,
  })
  const look = useMutation({
    gcTime: 0,
    mutationFn: (value: Value) => send(value, true),
    onSuccess: (answer, value) => {
      if (warningsOf(answer).length === 0) take.mutate(value)
    },
  })
  const asks = look.isSuccess && warningsOf(look.data).length > 0 && !take.isSuccess
  return {
    ask: (value: Value) => {
      take.reset()
      look.mutate(value)
    },
    pending: look.isPending || take.isPending,
    error: look.error ?? (asks ? undefined : take.error),
    question: asks && (
      <Confirm
        look="warn"
        title={title}
        action={action}
        pending={take.isPending}
        error={take.error}
        onConfirm={() => take.mutate(look.variables)}
        close={() => {
          look.reset()
          take.reset()
        }}
      >
        <Warnings answer={look.data} />
      </Confirm>
    ),
  }
}
