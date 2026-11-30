/**
 * The server a build is made for, as the desktop installers and the Android app have it: scripts/build_harmony.sh puts
 * QUEQIAO_DEFAULT_SERVER and QUEQIAO_DEFAULT_PIN here for the build (and puts this file back after). Empty: the login
 * page shows the server's fields (a developer's build, the tests').
 */
export class BuildConfig {
  static readonly DEFAULT_SERVER: string = '';
  static readonly DEFAULT_PIN: string = '';
}
