import { AppScreen, K } from '../model/Models';
import { DevicesView } from '../view/DevicesView';
import { LoginView } from '../view/LoginView';
import { SessionView } from '../view/SessionView';
import { Back } from '../view/Back';

/** The app's one page: logging in, the device list or a session, as the Engine says. */
@Entry
@Component
struct Index {
  @StorageProp(K.screen) screen: string = AppScreen.Login;

  onBackPress(): boolean {
    return Back.handle();
  }

  build() {
    Stack() {
      if (this.screen === AppScreen.Session) {
        SessionView()
      } else if (this.screen === AppScreen.Devices) {
        DevicesView()
      } else {
        LoginView()
      }
    }
    .width('100%')
    .height('100%')
  }
}
