import { Q } from './Theme';
import { Icons } from './Icons';

/** One of Queqiao's line icons (Icons.ets, 24 x 24 units) at `side` vp, stroked in `color`. */
@Component
export struct IconView {
  @Prop path: string = '';
  @Prop color: string = Q.NightText;
  @Prop side: number = 24;

  /** The path's numbers scaled from 24 units to the icon's size in px (Path draws in px); an arc's flags kept. */
  private scaled(): string {
    const k = vp2px(this.side) / 24;
    const out: Array<string> = [];
    const segments = this.path.match(/[MLCAZ][^MLCAZ]*/g) ?? [];
    for (const segment of segments) {
      const letter = segment.charAt(0);
      const numbers = segment.substring(1).trim().split(/\s+/).filter((n: string) => n.length > 0);
      const scaledNumbers: Array<string> = [];
      for (let i = 0; i < numbers.length; i++) {
        const keep = letter === 'A' && (i % 7 === 2 || i % 7 === 3 || i % 7 === 4);
        scaledNumbers.push(keep ? numbers[i] : (Number(numbers[i]) * k).toFixed(2));
      }
      out.push(letter + scaledNumbers.join(' '));
    }
    return out.join(' ');
  }

  build() {
    Path()
      .commands(this.scaled())
      .width(this.side)
      .height(this.side)
      .fill(Color.Transparent)
      .stroke(this.color)
      .strokeWidth(1.8 * this.side / 24)
      .strokeLineCap(LineCapStyle.Round)
      .strokeLineJoin(LineJoinStyle.Round)
  }
}

/** The night-blue band with the magpie and the name, as the desktop sidebar's top. */
@Component
export struct Header {
  @Prop subtitle: string = '';
  @BuilderParam trailing: () => void = Nothing;

  build() {
    Row() {
      Image($r('app.media.magpie')).width(36).height(36)
      Column() {
        Text($r('app.string.app_name')).fontColor(Q.NightText).fontSize(20).fontWeight(FontWeight.Bold)
        Text(this.subtitle).fontColor(Q.NightMuted).fontSize(13)
      }
      .alignItems(HorizontalAlign.Start)
      .layoutWeight(1)
      .margin({ left: 10 })

      this.trailing()
    }
    .width('100%')
    .padding({ left: 20, right: 20, top: 16, bottom: 16 })
    .linearGradient({ angle: 180, colors: [[Q.HeroTop, 0], [Q.Night, 1]] })
  }
}

@Builder
export function Nothing() {
}

/** The gold button of the desktop's windows. */
@Component
export struct GoldButton {
  @Prop text: string = '';
  @Prop active: boolean = true;
  @Prop fill: boolean = true;
  onTap: () => void = () => {
  };

  build() {
    Button(this.text)
      .type(ButtonType.Normal)
      .borderRadius(8)
      .height(46)
      .width(this.fill ? '100%' : 'auto')
      .padding({ left: 20, right: 20 })
      .backgroundColor(this.active ? Q.Gold : Q.Disabled)
      .fontColor(Q.OnGold)
      .fontSize(16)
      .fontWeight(FontWeight.Bold)
      .enabled(this.active)
      .onClick(() => this.onTap())
  }
}

/** A text field as the Android app's outlined fields: its label above. */
@Component
export struct Field {
  @Prop label: string = '';
  @Prop secret: boolean = false;
  @Prop numeric: boolean = false;
  @Prop value: string = '';
  @Prop dark: boolean = false;
  @Prop submitLabel: number = EnterKeyType.Next;
  onEdit: (value: string) => void = () => {
  };
  consumePaste: (value: string) => boolean = () => false;
  onSubmit: () => void = () => {
  };

  build() {
    Column({ space: 4 }) {
      Text(this.label).fontSize(13).fontColor(this.dark ? Q.NightMuted : Q.Secondary)
      TextInput({ text: this.value })
        .type(this.secret ? InputType.Password : (this.numeric ? InputType.Number : InputType.Normal))
        .enterKeyType(this.submitLabel as EnterKeyType)
        .height(46)
        .borderRadius(8)
        .backgroundColor(this.dark ? Q.NightChip : Q.Card)
        .fontColor(this.dark ? Q.NightText : Q.Text)
        .border({ width: 1, color: this.dark ? Q.NightChip : Q.Border })
        .onPaste((value: string, event: PasteEvent) => {
          if (this.consumePaste(value)) {
            event.preventDefault?.();
          }
        })
        .onChange((value: string) => this.onEdit(value))
        .onSubmit(() => this.onSubmit())
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
  }
}

/** A quick tile of the control center: an icon over its label, gold when on. */
@Component
export struct Tile {
  @Prop icon: string = '';
  @Prop label: string = '';
  @Prop on: boolean = false;
  @Prop tint: string = '';
  onTap: () => void = () => {
  };

  build() {
    Column() {
      IconView({ path: this.icon, color: this.tint.length > 0 ? this.tint : (this.on ? Q.Gold : Q.NightText), side: 26 })
      Text(this.label)
        .fontColor(this.on ? Q.Gold : Q.NightText)
        .fontSize(11)
        .maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
        .textAlign(TextAlign.Center)
        .margin({ top: 6 })
    }
    .width(76)
    .height(76)
    .padding(6)
    .justifyContent(FlexAlign.Center)
    .borderRadius(14)
    .backgroundColor(this.on ? Q.NightSelected : Q.NightChip)
    .border({ width: 1, color: this.on ? Q.Gold : Q.NightChip, radius: 14 })
    .onClick(() => this.onTap())
  }
}

@Component
export struct SectionTitle {
  @Prop text: string = '';

  build() {
    Text(this.text).fontColor(Q.NightMuted).fontSize(13).fontWeight(FontWeight.Bold).width('100%')
  }
}

/** A row of choices, the chosen one gold. */
@Component
export struct Segmented {
  @Prop labels: Array<string> = [];
  @Prop chosen: number = -1;
  onChoose: (index: number) => void = () => {
  };

  build() {
    Row({ space: 4 }) {
      ForEach(this.labels, (label: string, index: number) => {
        Text(label)
          .fontColor(index === this.chosen ? Q.OnGold : Q.NightText)
          .fontSize(13)
          .fontWeight(index === this.chosen ? FontWeight.Bold : FontWeight.Normal)
          .maxLines(1)
          .textAlign(TextAlign.Center)
          .height(38)
          .layoutWeight(1)
          .borderRadius(9)
          .backgroundColor(index === this.chosen ? Q.Gold : Color.Transparent)
          .onClick(() => this.onChoose(index))
      }, (label: string, index: number) => index + ':' + label)
    }
    .width('100%')
    .padding(4)
    .borderRadius(12)
    .backgroundColor(Q.NightChip)
  }
}

/** A row leading to a page: icon, title, summary, a chevron. */
@Component
export struct PageRow {
  @Prop icon: string = '';
  @Prop title: string = '';
  @Prop summary: string = '';
  @Prop last: boolean = false;
  @Prop dot: string = '';
  onTap: () => void = () => {
  };

  build() {
    Column() {
      Row() {
        IconView({ path: this.icon, color: Q.Gold, side: 22 })
        Text(this.title).fontColor(Q.NightText).fontSize(15).layoutWeight(1).maxLines(1).margin({ left: 12 })
        if (this.dot.length > 0) {
          Circle().width(8).height(8).fill(this.dot).margin({ right: 6 })
        }
        if (this.summary.length > 0) {
          Text(this.summary).fontColor(Q.NightMuted).fontSize(12).maxLines(1).margin({ right: 4 })
        }
        IconView({ path: Icons.ChevronRight, color: Q.NightMuted, side: 18 })
      }
      .width('100%')
      .padding({ left: 14, right: 14, top: 13, bottom: 13 })
      .onClick(() => this.onTap())

      if (!this.last) {
        Divider().color(Q.alpha(Q.Night, 0.6)).strokeWidth(1).margin({ left: 48 })
      }
    }
  }
}

/** A switch with its title and caption. */
@Component
export struct SwitchRow {
  @Prop title: string = '';
  @Prop caption: string = '';
  @Prop on: boolean = false;
  onChange: (on: boolean) => void = () => {
  };

  build() {
    Row() {
      Column() {
        Text(this.title).fontColor(Q.NightText).fontSize(15)
        if (this.caption.length > 0) {
          Text(this.caption).fontColor(Q.NightMuted).fontSize(12).margin({ top: 2 })
        }
      }
      .alignItems(HorizontalAlign.Start)
      .layoutWeight(1)

      Toggle({ type: ToggleType.Switch, isOn: this.on })
        .selectedColor(Q.Gold)
        .switchPointColor(this.on ? Q.OnGold : Q.NightMuted)
        .margin({ left: 10 })
        .onChange((on: boolean) => this.onChange(on))
    }
    .width('100%')
    .padding({ left: 14, right: 14, top: 12, bottom: 12 })
    .borderRadius(12)
    .backgroundColor(Q.NightChip)
  }
}

/** A row that does something at once. */
@Component
export struct ActionRow {
  @Prop icon: string = '';
  @Prop title: string = '';
  onTap: () => void = () => {
  };

  build() {
    Row() {
      IconView({ path: this.icon, color: Q.Gold, side: 22 })
      Text(this.title).fontColor(Q.NightText).fontSize(15).layoutWeight(1).margin({ left: 12 })
    }
    .width('100%')
    .padding(14)
    .borderRadius(12)
    .backgroundColor(Q.NightChip)
    .onClick(() => this.onTap())
  }
}

/** One of a list's choices: its label, a gold check when chosen. */
@Component
export struct ChoiceRow {
  @Prop label: string = '';
  @Prop chosen: boolean = false;
  @Prop last: boolean = false;
  onTap: () => void = () => {
  };

  build() {
    Column() {
      Row() {
        Text(this.label)
          .fontColor(this.chosen ? Q.Gold : Q.NightText)
          .fontSize(15)
          .fontWeight(this.chosen ? FontWeight.Bold : FontWeight.Normal)
          .maxLines(1)
          .layoutWeight(1)
        if (this.chosen) {
          IconView({ path: Icons.Check, color: Q.Gold, side: 18 })
        }
      }
      .width('100%')
      .padding({ left: 14, right: 14, top: 12, bottom: 12 })
      .onClick(() => this.onTap())

      if (!this.last) {
        Divider().color(Q.alpha(Q.Night, 0.6)).strokeWidth(1).margin({ left: 14 })
      }
    }
  }
}

/** A round button with an icon. */
@Component
export struct RoundIcon {
  @Prop icon: string = '';
  @Prop color: string = Q.NightText;
  onTap: () => void = () => {
  };

  build() {
    Stack() {
      IconView({ path: this.icon, color: this.color, side: 22 })
    }
    .width(40)
    .height(40)
    .borderRadius(20)
    .onClick(() => this.onTap())
  }
}
