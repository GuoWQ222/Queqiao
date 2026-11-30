import { promptAction } from '@kit.ArkUI';
import { Res } from '../common/Res';
import { Q } from '../common/Theme';

/** The system's dialogs with the app's words: a question with Cancel and a confirming button. */
export class Dialogs {
  /** True when the person chose `yes` (else Cancel, or the dialog was put away). */
  static async confirm(title: string, message: string, yes: string, yesColor: string = Q.Accent): Promise<boolean> {
    try {
      const result = await promptAction.showDialog({
        title: title,
        message: message,
        buttons: [
          { text: Res.s('cancel'), color: Q.Secondary },
          { text: yes, color: yesColor }
        ]
      });
      return result.index === 1;
    } catch (e) {
      return false;
    }
  }

  /** One of up to three answers (their index), or -1. */
  static async choose(title: string, message: string, answers: Array<string>): Promise<number> {
    try {
      const buttons: Array<promptAction.Button> = [];
      for (const answer of answers) {
        buttons.push({ text: answer, color: Q.Accent });
      }
      const result = await promptAction.showDialog({ title: title, message: message, buttons: buttons });
      return result.index;
    } catch (e) {
      return -1;
    }
  }
}
