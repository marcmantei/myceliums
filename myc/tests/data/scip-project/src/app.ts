import { Store } from './store'

function open<T>(kind: new () => T): T {
  return new kind()
}

export function run(): string {
  const store = open(Store)
  return store.load('a')
}
