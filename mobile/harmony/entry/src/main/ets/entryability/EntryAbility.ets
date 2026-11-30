import { AbilityConstant, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { Res } from '../common/Res';
import { Engine } from '../model/Engine';
import { K } from '../model/Models';
import { AppWindow } from '../view/AppWindow';

/** The app's one ability: starts the core (Engine) with it and shows the pages. */
export default class EntryAbility extends UIAbility {
  onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    Res.context = this.context;
    AppStorage.setOrCreate<boolean>(K.foreground, true);
    Engine.start(this.context);
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    try {
      AppWindow.attach(windowStage.getMainWindowSync());
    } catch (e) {
    }
    windowStage.loadContent('pages/Index');
  }

  // The session pauses while the app is away (SessionView watches this).
  onForeground(): void {
    AppStorage.setOrCreate<boolean>(K.foreground, true);
  }

  onBackground(): void {
    AppStorage.setOrCreate<boolean>(K.foreground, false);
  }
}
