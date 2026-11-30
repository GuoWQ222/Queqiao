import { common } from '@kit.AbilityKit';

/**
 * The app's strings (resources/{base,zh_CN}/element/string.json, English and Chinese, as the Android app's strings.xml), by name,
 * with Android's positional arguments: %1$s, %2$d, %1$.1f.
 */
export class Res {
  static context: common.UIAbilityContext | null = null;

  /** The string `name` in the phone's language. */
  static s(name: string): string {
    const context = Res.context;
    if (context === null) {
      return name;
    }
    try {
      return context.resourceManager.getStringByNameSync(name);
    } catch (e) {
      return name;
    }
  }

  /** The string `name` with its arguments put in. */
  static f(name: string, ...args: Array<string | number>): string {
    return Res.format(Res.s(name), args);
  }

  /** One or many: `name`_one or `name`_other (Android's plurals; Chinese has the one form). */
  static plural(name: string, count: number, ...args: Array<string | number>): string {
    return Res.format(Res.s(count === 1 ? name + '_one' : name + '_other'), args);
  }

  static format(template: string, args: Array<string | number>): string {
    return template.replace(/%(\d+)\$(\.(\d+))?([sdf])/g, (whole: string, index: string, dot: string, places: string,
      kind: string) => {
      const value = args[Number(index) - 1];
      if (value === undefined) {
        return whole;
      }
      if (kind === 'f' && typeof value === 'number') {
        return (value as number).toFixed(places ? Number(places) : 6);
      }
      if (kind === 'd' && typeof value === 'number') {
        return Math.trunc(value as number).toString();
      }
      return String(value);
    });
  }

  /** Whether the phone's language is Chinese (the relay places come in both). */
  static chinese(): boolean {
    const context = Res.context;
    if (context === null) {
      return false;
    }
    try {
      return context.resourceManager.getConfigurationSync().locale.startsWith('zh');
    } catch (e) {
      return false;
    }
  }
}
