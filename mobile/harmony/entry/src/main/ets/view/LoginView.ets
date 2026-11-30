import { BuildConfig } from '../common/BuildConfig';
import { Res } from '../common/Res';
import { Q } from '../common/Theme';
import { Field, GoldButton, Header } from '../common/Widgets';
import { Engine } from '../model/Engine';
import { K } from '../model/Models';
import { Back } from './Back';

/**
 * Logging in and signing up, two pages as on the desktop and the Android app: "Log in" only logs in to an account that
 * exists; "Create account" asks for the password twice and checks the server's rules first (the core's sign_up). A link
 * under the button goes from one page to the other. The server is the one the app was built for; its fields show only
 * in a build without one.
 */
@Component
export struct LoginView {
  @StorageProp(K.busy) busy: boolean = true;
  @StorageProp(K.error) error: string = '';
  @State server: string = BuildConfig.DEFAULT_SERVER;
  @State pin: string = BuildConfig.DEFAULT_PIN;
  @State user: string = '';
  @State password: string = '';
  @State repeat: string = '';
  /** The sign-up page (else the login page). */
  @State signUp: boolean = false;
  private showServer: boolean = BuildConfig.DEFAULT_SERVER.length === 0 || BuildConfig.DEFAULT_PIN.length === 0;

  aboutToAppear(): void {
    // Back on the sign-up page goes to the login page.
    Back.push('login', () => {
      if (this.signUp && !this.busy) {
        this.switchPage();
        return true;
      }
      return false;
    });
  }

  aboutToDisappear(): void {
    Back.remove('login');
  }

  private ready(): boolean {
    return !this.busy && this.user.trim().length > 0 && this.password.length > 0 && this.server.trim().length > 0 &&
      (!this.signUp || this.repeat.length > 0);
  }

  private submit(): void {
    if (!this.ready()) {
      return;
    }
    if (this.signUp) {
      Engine.get().signUp(this.server, this.pin, this.user, this.password, this.repeat);
    } else {
      Engine.get().logIn(this.server, this.pin, this.user, this.password);
    }
  }

  /** To the other page: the password typed again is cleared, and so is what the last page was told. */
  private switchPage(): void {
    this.signUp = !this.signUp;
    this.repeat = '';
    Engine.get().clearError();
  }

  build() {
    Column() {
      Header({ subtitle: Res.s('login_subtitle') })
      Scroll() {
        Column({ space: 12 }) {
          Text(Res.s(this.signUp ? 'create_account' : 'login_title'))
            .fontColor(Q.Text).fontSize(22).fontWeight(FontWeight.Bold).width('100%')
          Text(Res.s(this.signUp ? 'sign_up_hint' : 'login_hint')).fontColor(Q.Secondary).fontSize(14).width('100%')
          Field({ label: Res.s('user'), value: this.user, onEdit: (v: string) => {
            this.user = v;
          } })
          Field({
            label: Res.s('password'), value: this.password, secret: true,
            submitLabel: (this.signUp || this.showServer) ? EnterKeyType.Next : EnterKeyType.Go,
            onEdit: (v: string) => {
              this.password = v;
            },
            onSubmit: () => {
              if (!this.signUp && !this.showServer) {
                this.submit();
              }
            }
          })
          if (this.signUp) {
            Field({
              label: Res.s('repeat_password'), value: this.repeat, secret: true,
              submitLabel: this.showServer ? EnterKeyType.Next : EnterKeyType.Go,
              onEdit: (v: string) => {
                this.repeat = v;
              },
              onSubmit: () => {
                if (!this.showServer) {
                  this.submit();
                }
              }
            })
          }
          if (this.showServer) {
            Field({ label: Res.s('server'), value: this.server, onEdit: (v: string) => {
              this.server = v;
            } })
            Field({
              label: Res.s('pin'), value: this.pin, submitLabel: EnterKeyType.Go,
              onEdit: (v: string) => {
                this.pin = v;
              },
              onSubmit: () => this.submit()
            })
          }
          if (this.error.length > 0) {
            Text(this.error).fontColor(Q.Danger).fontSize(14).width('100%')
          } else if (this.signUp) {
            // The sign-up page says the rules for a new user name (as the desktop's status line).
            Text(Res.s('name_rules')).fontColor(Q.Secondary).fontSize(13).width('100%')
          }
          GoldButton({
            text: Res.s(this.signUp ? 'create_account' : 'log_in'), active: this.ready(),
            onTap: () => this.submit()
          })
          Text(Res.s(this.signUp ? 'to_log_in' : 'to_sign_up'))
            .fontColor(this.busy ? Q.Disabled : Q.Accent)
            .fontSize(14)
            .textAlign(TextAlign.Center)
            .width('100%')
            .padding({ top: 6, bottom: 6 })
            .onClick(() => {
              if (!this.busy) {
                this.switchPage();
              }
            })
          if (this.busy) {
            LoadingProgress().color(Q.Accent).width(28).height(28)
          }
        }
        .padding(24)
      }
      .layoutWeight(1)
      .align(Alignment.Top)

      Text(Res.s('copyright'))
        .fontColor(Q.Secondary)
        .fontSize(12)
        .textAlign(TextAlign.Center)
        .width('100%')
        .padding({ bottom: 12 })
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Q.White)
  }
}
