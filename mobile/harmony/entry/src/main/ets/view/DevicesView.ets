import queqiao from 'libqueqiao.so';
import { Res } from '../common/Res';
import { Q } from '../common/Theme';
import { Field, GoldButton, Header } from '../common/Widgets';
import { Engine } from '../model/Engine';
import { Device, K } from '../model/Models';
import { Dialogs } from './Dialogs';

/** "Taking control will disconnect {controller}. Do you want to continue?" with Take Control and Cancel. */
export async function askTakeOver(controller: string): Promise<boolean> {
  return Dialogs.confirm(Res.s('take_control'), Res.f('take_over_text', controller), Res.s('take_control'));
}

/** The account's PCs (the core leaves phones out: nobody controls one), and helping someone by help ID. */
@Component
export struct DevicesView {
  @StorageProp(K.devices) devices: Array<Device> = [];
  @StorageProp(K.error) error: string = '';

  private others(): Array<Device> {
    const own = Engine.get().ownDeviceId;
    return this.devices.filter((d: Device) => d.id !== own);
  }

  @Builder
  menu() {
    Text('⋮')
      .fontColor(Q.NightText)
      .fontSize(24)
      .padding(8)
      .bindMenu([{ value: Res.s('log_out'), action: () => {
        Engine.get().logOut();
      } }])
  }

  build() {
    Column() {
      Header({ subtitle: Res.s('my_devices'), trailing: this.menu })
      if (this.error.length > 0) {
        Text(this.error).fontColor(Q.Danger).fontSize(13).padding({ left: 20, right: 20, top: 8, bottom: 8 })
          .width('100%')
      }
      List({ space: 12 }) {
        if (this.others().length === 0) {
          ListItem() {
            Text(Res.s('no_devices')).fontColor(Q.Secondary).fontSize(15).padding({ top: 24, bottom: 24, left: 8, right: 8 })
          }
        }
        ForEach(this.others(), (device: Device) => {
          ListItem() {
            DeviceCard({ device: device })
          }
        }, (device: Device) => device.id + device.online + device.controllable + device.controlledBy + device.name)
        ListItem() {
          HelpCard()
        }
      }
      .layoutWeight(1)
      .padding(16)
      .width('100%')
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Q.White)
  }
}

@Component
struct DeviceCard {
  @Prop device: Device = new Device();
  /** Offline: woken up through another device of the account on its network (Wake-on-LAN). */
  @State asked: boolean = false;

  private async connect(): Promise<void> {
    // On a PC another device of the account controls: asked first (not for this phone's own session that the app's
    // last run left behind: taken over unasked).
    if (this.device.controlledBy.length > 0 && !Engine.get().heldByLastRun(this.device)) {
      if (await askTakeOver(this.device.controlledBy)) {
        Engine.get().connect(this.device, true);
      }
    } else {
      Engine.get().connect(this.device, this.device.controlledBy.length > 0);
    }
  }

  private async remove(): Promise<void> {
    if (await Dialogs.confirm(Res.f('remove_title', this.device.name), Res.s('remove_text'), Res.s('remove'),
      Q.Danger)) {
      Engine.get().removeDevice(this.device);
    }
  }

  build() {
    Column() {
      Row() {
        Circle().width(10).height(10).fill(this.device.online ? Q.Online : Q.Offline)
        Text(this.device.name)
          .fontColor(Q.White)
          .fontSize(18)
          .fontWeight(FontWeight.Bold)
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .layoutWeight(1)
          .margin({ left: 8 })
        Text('⋯')
          .fontColor(Q.HeroMuted)
          .fontSize(22)
          .padding({ left: 8, right: 8 })
          .bindMenu([{ value: Res.s('remove_from_account'), action: () => {
            this.remove();
          } }])
      }
      .width('100%')

      Text(Res.s(this.device.online ? 'online' : 'offline')).fontColor(Q.HeroMuted).fontSize(13).margin({ top: 4 })
        .width('100%')
      if (this.device.controlledBy.length > 0) {
        // The being-controlled banner: who controls it, and Disconnect.
        Row() {
          Column() {
            Text(Res.s('being_controlled')).fontColor(Q.Accent).fontSize(14).fontWeight(FontWeight.Bold)
            Text(Res.f('controlled_by', this.device.controlledBy)).fontColor(Q.Text).fontSize(13).maxLines(2)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
          }
          .alignItems(HorizontalAlign.Start)
          .layoutWeight(1)

          Text(Res.s('disconnect'))
            .fontColor(Q.Accent)
            .fontSize(13)
            .padding(8)
            .onClick(() => Engine.get().endControl(this.device))
        }
        .width('100%')
        .margin({ top: 10 })
        .padding({ left: 12, right: 12, top: 8, bottom: 8 })
        .borderRadius(8)
        .backgroundColor(Q.BannerBack)
      }
      Blank().height(14)
      if (this.device.online) {
        GoldButton({ text: Res.s('connect'), active: this.device.controllable, onTap: () => {
          this.connect();
        } })
      } else {
        GoldButton({ text: Res.s(this.asked ? 'wake_sent' : 'wake_up'), active: !this.asked, onTap: () => {
          this.asked = true;
          Engine.get().wake(this.device);
        } })
      }
    }
    .width('100%')
    .padding(16)
    .borderRadius(12)
    .linearGradient({ angle: 180, colors: [[Q.HeroTop, 0], [Q.HeroBottom, 1]] })
  }
}

/** Help someone: the help ID and code the other PC shows. */
@Component
struct HelpCard {
  @StorageProp(K.helping) helping: boolean = false;
  @State helpId: string = '';
  @State code: string = '';

  private pasteInvitation(value: string): boolean {
    const pair = queqiao.parseInvitation(value).split('/');
    if (pair.length !== 2) {
      return false;
    }
    this.helpId = pair[0];
    this.code = pair[1];
    return true;
  }

  build() {
    Column({ space: 10 }) {
      Text(Res.s('help_someone')).fontColor(Q.Text).fontSize(17).fontWeight(FontWeight.Bold).width('100%')
      Text(Res.s('help_hint')).fontColor(Q.Secondary).fontSize(13).width('100%')
      Field({
        label: Res.s('help_id'), value: this.helpId, numeric: true,
        consumePaste: (v: string) => this.pasteInvitation(v),
        onEdit: (v: string) => { this.helpId = v; }
      })
      Field({
        label: Res.s('help_code'), value: this.code,
        consumePaste: (v: string) => this.pasteInvitation(v),
        onEdit: (v: string) => { this.code = v; }
      })
      GoldButton({
        text: Res.s(this.helping ? 'help_waiting' : 'connect'),
        active: !this.helping && this.helpId.trim().length > 0,
        onTap: () => Engine.get().help(this.helpId, this.code)
      })
    }
    .width('100%')
    .padding(16)
    .borderRadius(12)
    .backgroundColor(Q.Card)
  }
}
