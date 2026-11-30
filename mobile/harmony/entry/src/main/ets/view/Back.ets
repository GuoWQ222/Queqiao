/**
 * The system's back gesture for the app's screens (only the page itself hears it: Index's onBackPress): the newest
 * handler first; one that returns true took it. As the Android app's BackHandlers.
 */
export class Back {
  private static handlers: Array<string> = [];
  private static actions: Map<string, () => boolean> = new Map<string, () => boolean>();

  static push(name: string, action: () => boolean): void {
    Back.remove(name);
    Back.handlers.push(name);
    Back.actions.set(name, action);
  }

  static remove(name: string): void {
    Back.handlers = Back.handlers.filter((n: string) => n !== name);
    Back.actions.delete(name);
  }

  /** True when a handler took the back. */
  static handle(): boolean {
    for (let i = Back.handlers.length - 1; i >= 0; i--) {
      const action = Back.actions.get(Back.handlers[i]);
      if (action !== undefined && action()) {
        return true;
      }
    }
    return false;
  }
}
