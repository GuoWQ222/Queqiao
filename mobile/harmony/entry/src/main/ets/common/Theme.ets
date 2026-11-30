/** Queqiao's colours, as the desktop windows and the Android app have them (Theme.kt): night blue, star gold. */
export class Q {
  static readonly Night: string = '#FF141A3B';
  static readonly NightSelected: string = '#FF263169';
  static readonly NightText: string = '#FFD2D7EE';
  static readonly NightMuted: string = '#FF8890B5';
  static readonly NightChip: string = '#FF2D3874';
  static readonly Gold: string = '#FFE3B45A';
  static readonly GoldHover: string = '#FFECC26E';
  static readonly OnGold: string = '#FF1A1F3F';
  static readonly Text: string = '#FF1B2140';
  static readonly Secondary: string = '#FF646B8C';
  static readonly Disabled: string = '#FFB4B9CC';
  static readonly Divider: string = '#FFE6E9F2';
  static readonly Card: string = '#FFF5F6FA';
  static readonly Accent: string = '#FF3D5FAE';
  /** The being-controlled banner's pale blue (as the desktop main window's). */
  static readonly BannerBack: string = '#FFEAF2FE';
  static readonly Online: string = '#FF2FBF71';
  static readonly Offline: string = '#FF9AA1B8';
  static readonly Border: string = '#FFCBCFDA';
  static readonly HeroTop: string = '#FF253070';
  static readonly HeroBottom: string = '#FF0E1330';
  static readonly HeroMuted: string = '#FFA9B1D6';
  static readonly Danger: string = '#FFC6423B';
  static readonly White: string = '#FFFFFFFF';
  static readonly Black: string = '#FF000000';

  /** `color` (#AARRGGBB) with the opacity `alpha` (0..1). */
  static alpha(color: string, alpha: number): string {
    const a = Math.round(Math.min(1, Math.max(0, alpha)) * 255).toString(16).toUpperCase();
    return '#' + (a.length < 2 ? '0' + a : a) + color.substring(3);
  }
}
