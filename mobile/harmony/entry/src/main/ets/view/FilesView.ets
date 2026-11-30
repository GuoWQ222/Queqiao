import { common, Want, wantConstant } from '@kit.AbilityKit';
import { fileIo as fs, fileUri, picker } from '@kit.CoreFileKit';
import { Icons } from '../common/Icons';
import { Res } from '../common/Res';
import { Q } from '../common/Theme';
import { GoldButton, IconView, RoundIcon } from '../common/Widgets';
import { Engine } from '../model/Engine';
import { K, RemoteEntry, RemoteListing, TransferJob } from '../model/Models';
import { Back } from './Back';

/*
 * The session's file transfer screen (the Android app's FilesScreen.kt): the PC's folders, from its places (drives,
 * Desktop, Documents, Downloads) down; files and folders chosen there come to the phone; the phone's documents go up
 * into the folder shown (from the places: the PC's Downloads\Queqiao). The transfers list shows each with its progress,
 * pause, cancel, and opens or saves what came. The phone never serves: the PC cannot reach the phone's files.
 */

/** A size as people read it: 950 B, 12.3 KB, 4.5 MB, 1.20 GB. */
export function sizeText(bytes: number): string {
  if (bytes < 1000) {
    return bytes + ' B';
  }
  if (bytes < 1e6) {
    return (bytes / 1e3).toFixed(1) + ' KB';
  }
  if (bytes < 1e9) {
    return (bytes / 1e6).toFixed(1) + ' MB';
  }
  return (bytes / 1e9).toFixed(2) + ' GB';
}

/** The last part of a PC path ("C:\Users\me\Desktop" -> "Desktop", "C:\" -> "C:"). */
export function lastPart(path: string): string {
  let trimmed = path;
  while (trimmed.endsWith('/') || trimmed.endsWith('\\')) {
    trimmed = trimmed.substring(0, trimmed.length - 1);
  }
  if (trimmed.length === 0) {
    return path;
  }
  const at = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return at >= 0 && at + 1 < trimmed.length ? trimmed.substring(at + 1) : trimmed;
}

function dateText(seconds: number): string {
  const d = new Date(seconds * 1000);
  const two = (n: number) => (n < 10 ? '0' : '') + n;
  return d.getFullYear() + '-' + two(d.getMonth() + 1) + '-' + two(d.getDate()) + ' ' + two(d.getHours()) + ':' +
    two(d.getMinutes());
}

/** A job's line: its progress while it goes, else how it ended. */
function jobLine(job: TransferJob): string {
  const sizes = job.bytes > 0 ? Res.f('files_size_of', sizeText(job.bytesDone), sizeText(job.bytes)) : '';
  const files = job.files > 1 ? Res.plural('files_count', job.files, job.filesDone, job.files) : '';
  const join = (parts: Array<string>) => parts.filter((p: string) => p.length > 0).join(' · ');
  switch (job.state) {
    case 'done':
      return join([Res.s('files_done'), sizeText(job.bytes), files]);
    case 'failed':
      return Res.f('files_failed', job.reason);
    case 'cancelled':
      return Res.s('files_cancelled');
    case 'paused':
      return join([Res.s('files_paused'), sizes, files]);
    case 'waiting':
      return Res.s('files_waiting');
    default:
      return join([sizes, files]);
  }
}

/** A file's type by its extension, for the app that shows it. */
function mimeOf(path: string): string {
  const dot = path.lastIndexOf('.');
  const ext = dot >= 0 ? path.substring(dot + 1).toLowerCase() : '';
  const types: Record<string, string> = {
    'txt': 'text/plain', 'log': 'text/plain', 'csv': 'text/csv', 'html': 'text/html', 'htm': 'text/html',
    'pdf': 'application/pdf', 'zip': 'application/zip', 'json': 'application/json',
    'png': 'image/png', 'jpg': 'image/jpeg', 'jpeg': 'image/jpeg', 'gif': 'image/gif', 'webp': 'image/webp',
    'bmp': 'image/bmp', 'mp4': 'video/mp4', 'mkv': 'video/x-matroska', 'mov': 'video/quicktime',
    'mp3': 'audio/mpeg', 'wav': 'audio/wav', 'flac': 'audio/flac', 'm4a': 'audio/mp4',
    'doc': 'application/msword', 'docx': 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
    'xls': 'application/vnd.ms-excel', 'xlsx': 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    'ppt': 'application/vnd.ms-powerpoint',
    'pptx': 'application/vnd.openxmlformats-officedocument.presentationml.presentation'
  };
  const found: string | undefined = types[ext];
  return found ?? '*/*';
}

function isFile(path: string): boolean {
  try {
    return path.length > 0 && fs.statSync(path).isFile();
  } catch (e) {
    return false;
  }
}

@Component
export struct FilesView {
  @Prop deviceName: string = '';
  @StorageProp(K.listing) listing: RemoteListing = new RemoteListing();
  @StorageProp(K.listingLoading) loading: boolean = true;
  @StorageProp(K.transfers) jobs: Array<TransferJob> = [];
  /** 0: the PC's folders; 1: the transfers. */
  @State tab: number = 0;
  @State path: string = '';
  @State selected: Array<string> = [];
  onClose: () => void = () => {
  };

  aboutToAppear(): void {
    Engine.get().listFolder(this.path);
    Back.push('files', () => {
      if (this.tab === 0 && !this.loading && this.listing.path.length > 0) {
        this.go(this.listing.parent);
      } else {
        this.onClose();
      }
      return true;
    });
  }

  aboutToDisappear(): void {
    Back.remove('files');
  }

  private go(to: string): void {
    this.path = to;
    this.selected = [];
    Engine.get().listFolder(to);
  }

  private toggle(path: string): void {
    this.selected = this.selected.includes(path) ? this.selected.filter((p: string) => p !== path) :
      this.selected.concat([path]);
  }

  private download(): void {
    const paths = this.selected;
    this.selected = [];
    this.tab = 1;
    Engine.get().fetch(paths);
  }

  /** The phone's documents, picked, up into the folder shown. */
  private upload(): void {
    const into = this.listing.path;
    const context = getContext(this) as common.UIAbilityContext;
    const options = new picker.DocumentSelectOptions();
    options.maxSelectNumber = 100;
    new picker.DocumentViewPicker(context).select(options).then((uris: Array<string>) => {
      if (uris.length > 0) {
        Engine.get().sendFiles(uris, into);
        this.tab = 1;
      }
    }).catch(() => {
    });
  }

  private going(): number {
    return this.jobs.filter((j: TransferJob) => !j.finished).length;
  }

  @Builder
  tabChip(label: string, index: number) {
    Text(label)
      .fontColor(this.tab === index ? Q.Gold : Q.NightText)
      .fontSize(13)
      .fontWeight(FontWeight.Bold)
      .maxLines(1)
      .textAlign(TextAlign.Center)
      .padding({ top: 9, bottom: 9 })
      .layoutWeight(1)
      .borderRadius(10)
      .backgroundColor(this.tab === index ? Q.NightSelected : Q.NightChip)
      .border({ width: 1, color: this.tab === index ? Q.Gold : Q.NightChip, radius: 10 })
      .onClick(() => {
        this.tab = index;
      })
  }

  build() {
    Column() {
      Row() {
        RoundIcon({ icon: Icons.Close, onTap: () => this.onClose() })
        Column() {
          Text(Res.s('files_title')).fontColor(Q.NightText).fontSize(17).fontWeight(FontWeight.Bold)
          Text(this.deviceName).fontColor(Q.NightMuted).fontSize(12).maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
        }
        .alignItems(HorizontalAlign.Start)
        .layoutWeight(1)
        .margin({ left: 8 })
      }
      .width('100%')
      .padding(8)

      Row({ space: 8 }) {
        this.tabChip(Res.s('files_tab_pc'), 0)
        this.tabChip(this.going() > 0 ? Res.f('files_tab_transfers_going', this.going()) : Res.s('files_tab_transfers'), 1)
      }
      .width('100%')
      .padding({ left: 12, right: 12, bottom: 8 })

      if (this.tab === 0) {
        this.pcPane()
      } else {
        this.transfersPane()
      }
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Q.Night)
  }

  @Builder
  pcPane() {
    Column() {
      // Where the list is: the folder's name and full path, and the way up.
      Row() {
        if (!this.loading && this.listing.path.length > 0) {
          RoundIcon({ icon: Icons.ChevronLeft, onTap: () => this.go(this.listing.parent) })
        }
        Column() {
          Text(this.listing.path.length === 0 ? Res.s('files_places') : lastPart(this.listing.path))
            .fontColor(Q.NightText).fontSize(15).fontWeight(FontWeight.Bold).maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
          if (this.listing.path.length > 0) {
            Text(this.listing.path).fontColor(Q.NightMuted).fontSize(11).maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
          }
        }
        .alignItems(HorizontalAlign.Start)
        .layoutWeight(1)
        .padding({ left: 6, right: 6 })
      }
      .width('100%')
      .padding({ left: 8, right: 8 })

      Stack() {
        if (this.loading) {
          LoadingProgress().color(Q.Gold).width(40).height(40)
        } else if (this.listing.error.length > 0) {
          Text(Res.f('files_unreadable', this.listing.error)).fontColor(Q.NightMuted).fontSize(14).padding(24)
        } else if (this.listing.entries.length === 0) {
          Text(Res.s('files_empty')).fontColor(Q.NightMuted).fontSize(14).padding(24)
        } else {
          List() {
            ForEach(this.listing.entries, (entry: RemoteEntry) => {
              ListItem() {
                this.entryRow(entry)
              }
            }, (entry: RemoteEntry) => entry.path + ':' + this.selected.includes(entry.path))
          }
          .width('100%')
          .height('100%')
        }
      }
      .layoutWeight(1)
      .width('100%')

      // What can be done here: the chosen ones to the phone, or the phone's files up into this folder.
      Column() {
        if (this.selected.length > 0) {
          Row() {
            Text(Res.f('files_selected', this.selected.length)).fontColor(Q.NightText).fontSize(13).layoutWeight(1)
            Text(Res.s('files_clear_selection')).fontColor(Q.Gold).fontSize(13).fontWeight(FontWeight.Bold).padding(8)
              .onClick(() => {
                this.selected = [];
              })
          }
          .width('100%')
          .margin({ bottom: 6 })

          GoldButton({ text: Res.f('files_download', this.selected.length), onTap: () => this.download() })
        } else {
          Text(this.listing.path.length === 0 ? Res.s('files_upload_downloads') :
            Res.f('files_upload_into', lastPart(this.listing.path)))
            .fontColor(Q.NightMuted).fontSize(12).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
            .width('100%')
            .margin({ bottom: 6 })
          GoldButton({
            text: Res.s('files_upload'), active: !this.loading && this.listing.error.length === 0,
            onTap: () => this.upload()
          })
        }
      }
      .width('100%')
      .padding(12)
      .backgroundColor(Q.NightSelected)
    }
    .layoutWeight(1)
  }

  @Builder
  entryRow(entry: RemoteEntry) {
    Row() {
      IconView({
        path: entry.kind === 'file' ? Icons.File : (entry.kind === 'drive' ? Icons.Drive : Icons.Folder),
        color: entry.isFile ? Q.NightText : Q.Gold, side: 24
      })
      Column() {
        Text(entry.label).fontColor(Q.NightText).fontSize(14).maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        if (entry.isFile || entry.modified > 0) {
          Text([entry.isFile ? sizeText(entry.size) : '', entry.modified > 0 ? dateText(entry.modified) : '']
            .filter((p: string) => p.length > 0).join(' · '))
            .fontColor(Q.NightMuted).fontSize(11)
        }
      }
      .alignItems(HorizontalAlign.Start)
      .layoutWeight(1)
      .margin({ left: 12 })

      // The places (drives, the person's folders) are gone into, not fetched whole.
      if (this.listing.path.length > 0) {
        Stack() {
          Circle()
            .width(22)
            .height(22)
            .fill(this.selected.includes(entry.path) ? Q.Gold : Q.Night)
            .stroke(this.selected.includes(entry.path) ? Q.Gold : Q.NightMuted)
            .strokeWidth(1.5)
          if (this.selected.includes(entry.path)) {
            IconView({ path: Icons.Check, color: Q.OnGold, side: 16 })
          }
        }
        .width(40)
        .height(40)
        .onClick(() => this.toggle(entry.path))
      } else if (!entry.isFile) {
        IconView({ path: Icons.ChevronRight, color: Q.NightMuted, side: 20 })
      }
    }
    .width('100%')
    .padding({ left: 14, right: 14, top: 10, bottom: 10 })
    .backgroundColor(this.selected.includes(entry.path) ? Q.NightSelected : Q.Night)
    .onClick(() => {
      if (entry.isFile) {
        this.toggle(entry.path);
      } else {
        this.go(entry.path);
      }
    })
  }

  @Builder
  transfersPane() {
    Column() {
      Text(Res.s('files_saved_to_app')).fontColor(Q.NightMuted).fontSize(12)
        .padding({ left: 16, right: 16, top: 4, bottom: 4 }).width('100%')
      if (this.jobs.length === 0) {
        Text(Res.s('files_none')).fontColor(Q.NightMuted).fontSize(14).padding(24).layoutWeight(1)
      } else {
        List() {
          ForEach(this.jobs.slice().reverse(), (job: TransferJob) => {
            ListItem() {
              JobRow({ job: job })
            }
          }, (job: TransferJob) => job.id + ':' + job.state + ':' + job.bytesDone + ':' + job.filesDone)
        }
        .layoutWeight(1)
        .width('100%')
      }
      if (this.jobs.filter((j: TransferJob) => j.finished).length > 0) {
        Text(Res.s('files_clear_finished')).fontColor(Q.Gold).fontSize(13).fontWeight(FontWeight.Bold).padding(16)
          .onClick(() => Engine.get().clearTransfers())
      }
    }
    .layoutWeight(1)
    .alignItems(HorizontalAlign.End)
  }
}

@Component
struct JobRow {
  @Prop job: TransferJob = new TransferJob();

  /** A received file opened in an app that shows it. */
  private open(path: string): void {
    const context = getContext(this) as common.UIAbilityContext;
    const want: Want = {
      action: 'ohos.want.action.viewData',
      uri: fileUri.getUriFromPath(path),
      type: mimeOf(path),
      flags: wantConstant.Flags.FLAG_AUTH_READ_URI_PERMISSION
    };
    context.startAbility(want).catch(() => Engine.toast(Res.s('files_no_app')));
  }

  /** A received file saved where the Files app shows it (the system's save dialog). */
  private save(path: string): void {
    const context = getContext(this) as common.UIAbilityContext;
    const options = new picker.DocumentSaveOptions();
    options.newFileNames = [path.substring(path.lastIndexOf('/') + 1)];
    new picker.DocumentViewPicker(context).save(options).then((uris: Array<string>) => {
      if (uris.length === 0) {
        return;
      }
      const out = fs.openSync(uris[0], fs.OpenMode.WRITE_ONLY | fs.OpenMode.CREATE | fs.OpenMode.TRUNC);
      const source = fs.openSync(path, fs.OpenMode.READ_ONLY);
      fs.copyFileSync(source.fd, out.fd);
      fs.closeSync(source);
      fs.closeSync(out);
      Engine.toast(Res.s('files_saved'));
    }).catch(() => {
    });
  }

  build() {
    Column() {
      Row() {
        IconView({
          path: this.job.sending ? Icons.Upload : Icons.Download,
          color: this.job.state === 'failed' ? Q.Danger : Q.Gold, side: 22
        })
        Column() {
          Text(this.job.name).fontColor(Q.NightText).fontSize(14).maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
          Text(jobLine(this.job)).fontColor(this.job.state === 'failed' ? Q.Danger : Q.NightMuted).fontSize(11)
            .maxLines(2).textOverflow({ overflow: TextOverflow.Ellipsis })
        }
        .alignItems(HorizontalAlign.Start)
        .layoutWeight(1)
        .margin({ left: 10 })

        if (!this.job.finished && this.job.canPause) {
          RoundIcon({
            icon: this.job.state === 'paused' ? Icons.Play : Icons.Pause,
            onTap: () => Engine.get().pauseTransfer(this.job.id, this.job.state !== 'paused')
          })
        }
        if (!this.job.finished) {
          RoundIcon({ icon: Icons.Close, onTap: () => Engine.get().cancelTransfer(this.job.id) })
        }
        if (this.job.state === 'done' && !this.job.sending && isFile(this.job.arrived)) {
          Text(Res.s('files_open')).fontColor(Q.Gold).fontSize(13).fontWeight(FontWeight.Bold).padding(8)
            .onClick(() => this.open(this.job.arrived))
          Text(Res.s('files_save')).fontColor(Q.Gold).fontSize(13).fontWeight(FontWeight.Bold).padding(8)
            .onClick(() => this.save(this.job.arrived))
        }
      }
      .width('100%')

      if (!this.job.finished) {
        Progress({ value: this.job.fraction * 100, total: 100, type: ProgressType.Linear })
          .color(Q.Gold)
          .backgroundColor(Q.NightChip)
          .width('100%')
          .height(4)
          .margin({ top: 6 })
      }
    }
    .width('100%')
    .padding({ left: 14, right: 14, top: 8, bottom: 8 })
  }
}
