export class Store {
  load(key: string): string {
    return key
  }
}

export class Disk {
  load(key: string): string {
    return `disk:${key}`
  }
}
