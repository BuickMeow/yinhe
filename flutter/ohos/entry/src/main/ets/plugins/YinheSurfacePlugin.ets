/*
 * YINHE 的 ArkTS 侧平台桥（对应 Android 的 MainActivity 方法通道）。
 *
 * 链路：Flutter 外接纹理（Flutter-OH 的 TextureRegistry）
 *       → OHNativeWindow*（bigint）
 *       → NAPI（libyinhe_napi.so）→ libyinhe_flutter.so 的 C ABI → wgpu(GL) 渲染。
 *
 * Dart 只认 `yinhe/surface` 这条 MethodChannel，与 Android 保持一致。
 * 文件选择用系统 DocumentViewPicker，选中的文件先复制到应用沙箱（Rust 只认真实路径）。
 */

import yinhe from 'libyinhe_napi.so';
import {
  FlutterEngine,
  FlutterRenderer,
  MethodCall,
  MethodCallHandler,
  MethodChannel,
  MethodResult,
  SurfaceTextureEntry,
} from '@ohos/flutter_ohos';
import common from '@ohos.app.ability.common';
import fs from '@ohos.file.fs';
import picker from '@ohos.file.picker';

const CHANNEL_NAME = 'yinhe/surface';

/** 大文件复制分块大小（1MB）与进度上报节流间隔（~100ms）。 */
const COPY_CHUNK_SIZE = 1024 * 1024;
const COPY_PROGRESS_INTERVAL_MS = 100;

function baseName(uri: string): string {
  const slash = uri.lastIndexOf('/');
  return slash >= 0 ? uri.substring(slash + 1) : uri;
}

export class YinheSurfacePlugin implements MethodCallHandler {
  private readonly engine: FlutterEngine;
  private readonly renderer: FlutterRenderer;
  private readonly channel: MethodChannel;
  private readonly context: common.UIAbilityContext;

  private mainTextureId: number = -1;
  private amTextureId: number = -1;
  private mainEntry: SurfaceTextureEntry | null = null;
  private amEntry: SurfaceTextureEntry | null = null;

  /** 当前工程的保存位置（projectPath → uri），按工程身份路径索引。 */
  private projectUris: Map<string, string> = new Map();
  /** 每次导出/保存使用独立暂存文件，取消或重试互不覆盖。 */
  private tempSeq: number = 0;

  constructor(engine: FlutterEngine, context: common.UIAbilityContext) {
    this.engine = engine;
    this.context = context;
    this.renderer = engine.getFlutterRenderer();
    this.channel = new MethodChannel(engine.getDartExecutor().getBinaryMessenger(), CHANNEL_NAME);
    this.channel.setMethodCallHandler(this);
    // Rust 需要沙箱 files 目录：设置/最近文件/音色库列表都落在这里。
    // codeDir 供 NAPI 拼出 libs/arm64/libyinhe_flutter.so 的绝对路径再 dlopen
    // （按 soname 在鸿蒙上不保证能找到）；filesDir 供 Rust 落盘。
    yinhe.init(context.bundleCodeDir, context.filesDir);
  }

  onMethodCall(call: MethodCall, result: MethodResult): void {
    switch (call.method) {
      case 'getTextureId':
        result.success(this.ensureMain());
        break;
      case 'ensureSurface':
        this.ensureMain();
        result.success(null);
        break;
      case 'getAutomationTextureId':
        result.success(this.ensureAutomation());
        break;
      case 'ensureAutomationSurface':
        this.ensureAutomation();
        result.success(null);
        break;
      case 'setSize': {
        const w = call.argument('w') as number;
        const h = call.argument('h') as number;
        const lw = call.argument('lw') as number;
        const lh = call.argument('lh') as number;
        const id = this.ensureMain();
        this.renderer.setTextureBufferSize(id, w, h);
        yinhe.setSize(w, h);
        yinhe.setViewport(lw, lh);
        result.success(null);
        break;
      }
      case 'setAutomationSize': {
        const w = call.argument('w') as number;
        const h = call.argument('h') as number;
        const id = this.ensureAutomation();
        this.renderer.setTextureBufferSize(id, w, h);
        yinhe.setAutomationSize(w, h);
        result.success(null);
        break;
      }
      case 'openFilePicker':
        this.pickProject(this.readExts(call), result);
        break;
      case 'openSoundFontPicker':
        this.pickSoundfont(this.readExts(call), result);
        break;
      case 'exportTempPath': {
        const ext = (call.argument('ext') as string | null) ?? '';
        result.success(this.nextTempPath(ext));
        break;
      }
      case 'saveProject': {
        const name = (call.argument('name') as string | null) ?? 'Untitled';
        const saveAs = (call.argument('saveAs') as boolean | null) ?? false;
        const projectPath = (call.argument('projectPath') as string | null) ?? '';
        const tempPathArg = call.argument('tempPath') as string | null;
        const requestId =
          ((call.argument('requestId') as number | null) ?? 0);
        const tempPath = tempPathArg !== null && tempPathArg.length > 0
          ? tempPathArg
          : this.nextTempPath('');
        // 与 Android/iOS 一致：立即完成 MethodChannel 调用，结果通过事件回传。
        this.saveProject(name, saveAs, projectPath, tempPath, requestId);
        result.success(null);
        break;
      }
      case 'openSavePicker': {
        const name = (call.argument('name') as string | null) ?? 'Untitled';
        this.saveProject(name, true, '', this.nextTempPath(''), 0);
        result.success(null);
        break;
      }
      case 'saveExport': {
        const name = (call.argument('name') as string | null) ?? 'export';
        const ext = (call.argument('ext') as string | null) ?? '';
        const tempPath = call.argument('tempPath') as string | null;
        this.saveExport(name, ext, tempPath, result);
        break;
      }
      case 'rememberProject': {
        const path = (call.argument('path') as string | null)
          ?? (call.argument('name') as string | null) ?? '';
        this.rememberProject(path);
        result.success(null);
        break;
      }
      default:
        result.error('unsupported', `鸿蒙暂不支持 ${call.method}`, null);
        break;
    }
  }

  /** Ability 退出时断开纹理。 */
  dispose(): void {
    this.channel.setMethodCallHandler(null);
    if (this.mainEntry !== null) {
      this.renderer.unregisterTexture(this.mainTextureId);
      this.mainEntry = null;
      this.mainTextureId = -1;
    }
    if (this.amEntry !== null) {
      this.renderer.unregisterTexture(this.amTextureId);
      this.amEntry = null;
      this.amTextureId = -1;
    }
    yinhe.clearSurface();
  }

  private ensureMain(): number {
    if (this.mainEntry !== null) {
      return this.mainTextureId;
    }
    const id = this.renderer.getTextureId();
    const entry = this.renderer.registerTexture(id);
    // 接口 `SurfaceTextureEntry` 只暴露已废弃的 getNativeWindowId（number），
    // 真正的 OHNativeWindow* 在 FlutterNapi 上（bigint），这里直接取。
    const ptr = this.engine.getFlutterNapi().getTextureNativeWindowPtr(id);
    yinhe.setSurface(ptr);
    this.mainEntry = entry;
    this.mainTextureId = id;
    return id;
  }

  private ensureAutomation(): number {
    if (this.amEntry !== null) {
      return this.amTextureId;
    }
    const id = this.renderer.getTextureId();
    const entry = this.renderer.registerTexture(id);
    yinhe.setAutomationSurface(this.engine.getFlutterNapi().getTextureNativeWindowPtr(id));
    this.amEntry = entry;
    this.amTextureId = id;
    return id;
  }

  // ── 文件选择 ──

  /** 本轮允许的扩展名（小写、不含点），由 Dart `core/platform_files.dart` 下发。 */
  private readExts(call: MethodCall): string[] {
    const raw = call.argument('exts') as string[] | null;
    return (raw ?? []).map((e: string) => e.toLowerCase());
  }

  private async pickProject(exts: string[], result: MethodResult): Promise<void> {
    try {
      const uri = await this.selectFile(exts);
      if (uri === null) {
        this.channel.invokeMethod('onFilePickCancelled', null, null);
        result.success(null);
        return;
      }
      const name = baseName(uri);
      if (!this.isAllowed(exts, name)) {
        this.channel.invokeMethod('onFileRejected', name, null);
        result.success(null);
        return;
      }
      try {
        const dest = await this.copyToSandbox(uri, 'open', name);
        this.channel.invokeMethod('onFilePicked', dest, null);
      } catch (e) {
        console.error(`[yinhe] 导入工程失败: ${e}`);
        this.channel.invokeMethod('onFileRejected', name, null);
      }
      result.success(null);
    } catch (e) {
      result.error('pick_failed', `${e}`, null);
    }
  }

  private async pickSoundfont(exts: string[], result: MethodResult): Promise<void> {
    try {
      const uri = await this.selectFile(exts);
      if (uri === null) {
        this.channel.invokeMethod('onFilePickCancelled', null, null);
        result.success(null);
        return;
      }
      const name = baseName(uri);
      if (!this.isAllowed(exts, name)) {
        this.channel.invokeMethod('onSoundfontRejected', name, null);
        result.success(null);
        return;
      }
      try {
        // 压缩包还是裸音色库、以及入表，都由 Dart 判定/调用。
        const dest = await this.copyToSandbox(uri, 'soundfont', name);
        this.channel.invokeMethod('onSoundFontPicked', dest, null);
      } catch (e) {
        console.error(`[yinhe] 导入音色库失败: ${e}`);
        this.channel.invokeMethod('onSoundfontRejected', name, null);
      }
      result.success(null);
    } catch (e) {
      result.error('pick_failed', `${e}`, null);
    }
  }

  /** 扩展名是否在白名单里（无扩展名视为不匹配）。 */
  private isAllowed(exts: string[], name: string): boolean {
    const dot = name.lastIndexOf('.');
    if (dot < 0) {
      return false;
    }
    return exts.includes(name.substring(dot + 1).toLowerCase());
  }

  private nextTempPath(ext: string): string {
    this.tempSeq += 1;
    const id = `${Date.now()}_${this.tempSeq}`;
    const file = ext.length === 0
      ? `export_${id}.yin`
      : `export_tmp_${id}.${ext}`;
    return `${this.context.filesDir}/${file}`;
  }

  private rememberProject(path: string): void {
    // 工程身份按 projectPath 索引；切换/新建只影响以后首次保存的路径选择，
    // 不删除旧工程已记住的保存目标（另存为/回到旧工程仍可覆盖原位置）。
    if (path.length > 0 && !this.projectUris.has(path)) {
      console.info('[yinhe] 工程无显式保存目标，首次保存将重新选择位置');
    }
  }

  private sendProjectSaveEvent(
    method: string,
    requestId: number,
    value: string,
    newPath: string = ''
  ): void {
    const payload: Map<string, Object> = new Map();
    payload.set('requestId', requestId);
    payload.set('value', value);
    if (newPath.length > 0) {
      payload.set('newPath', newPath);
    }
    this.channel.invokeMethod(method, payload, null);
  }

  private async saveProject(
    name: string,
    saveAs: boolean,
    projectPath: string,
    tempPath: string,
    requestId: number
  ): Promise<void> {
    const fileName = name.endsWith('.yin') ? name : `${name}.yin`;
    try {
      if (!saveAs && projectPath.length > 0) {
        const known = this.projectUris.get(projectPath);
        if (known !== undefined) {
          await this.copyToUri(tempPath, known, 'saveProject', fileName);
          // 私有身份副本保持最新，最近列表重新打开不会读到旧内容。
          await this.copyChunked(
            tempPath, projectPath,
            fs.OpenMode.CREATE | fs.OpenMode.READ_WRITE | fs.OpenMode.TRUNC,
            'saveProject', fileName, false);
          this.sendProjectSaveEvent(
            'onProjectSaved', requestId, 'ok', projectPath);
          return;
        }
      }
      const uri = await this.saveFile(fileName);
      if (uri === null) {
        this.sendProjectSaveEvent('onProjectSaveCancelled', requestId, 'cancel');
        return;
      }
      await this.copyToUri(tempPath, uri, 'saveProject', fileName);
      // 唯一暂存文件本身就是新工程私有身份副本（与 Android 新身份含义一致）。
      this.projectUris.set(tempPath, uri);
      this.sendProjectSaveEvent('onProjectSaved', requestId, 'ok', tempPath);
    } catch (e) {
      this.sendProjectSaveEvent('onProjectSaveFailed', requestId, `${e}`);
    }
  }

  private async saveExport(
    name: string,
    ext: string,
    tempPathArg: string | null,
    result: MethodResult
  ): Promise<void> {
    const tempPath = tempPathArg !== null && tempPathArg.length > 0
      ? tempPathArg
      : this.nextTempPath(ext);
    try {
      const fileName = ext.length === 0
        ? name
        : (name.toLowerCase().endsWith(`.${ext}`) ? name : `${name}.${ext}`);
      const uri = await this.saveFile(fileName);
      if (uri === null) {
        result.error('cancelled', '用户取消保存', null);
        return;
      }
      await this.copyToUri(tempPath, uri, 'saveExport', fileName);
      this.channel.invokeMethod('onExportSaved', fileName, null);
      result.success(null);
    } catch (e) {
      result.error('save_failed', `${e}`, null);
    }
  }

  private async selectFile(exts: string[]): Promise<string | null> {
    const options = new picker.DocumentSelectOptions();
    options.maxSelectNumber = 1;
    options.fileSuffixFilters = exts.map((e: string) => `.${e}`);
    const viewPicker = new picker.DocumentViewPicker(this.context);
    const uris = await viewPicker.select(options);
    return uris.length > 0 ? uris[0] : null;
  }

  private async saveFile(name: string): Promise<string | null> {
    const options = new picker.DocumentSaveOptions();
    options.newFileNames = [name];
    const viewPicker = new picker.DocumentViewPicker(this.context);
    const uris = await viewPicker.save(options);
    return uris.length > 0 ? uris[0] : null;
  }

  /** 系统选择器给的 uri → 应用沙箱里的真实路径（Rust 只认路径）。 */
  private async copyToSandbox(uri: string, kind: string, name: string): Promise<string> {
    const dest = `${this.context.filesDir}/${name.length > 0 ? name : 'picked.bin'}`;
    await this.copyChunked(
      uri, dest,
      fs.OpenMode.CREATE | fs.OpenMode.READ_WRITE | fs.OpenMode.TRUNC,
      kind, name);
    return dest;
  }

  /** 沙箱文件 → 用户选中的保存位置。 */
  private async copyToUri(
    srcPath: string, uri: string, kind: string, name: string
  ): Promise<void> {
    await this.copyChunked(
      srcPath, uri, fs.OpenMode.READ_WRITE | fs.OpenMode.TRUNC, kind, name);
  }

  // ── 复制进度事件 ──

  private copyEvent(kind: string, name: string, total: number): Map<string, Object> {
    const payload: Map<string, Object> = new Map();
    payload.set('kind', kind);
    payload.set('name', name);
    payload.set('total', total);
    return payload;
  }

  private emitCopyStart(kind: string, name: string, total: number): void {
    this.channel.invokeMethod('onCopyStart', this.copyEvent(kind, name, total), null);
  }

  private emitCopyProgress(kind: string, name: string, total: number, done: number): void {
    const payload = this.copyEvent(kind, name, total);
    payload.set('done', done);
    this.channel.invokeMethod('onCopyProgress', payload, null);
  }

  /**
   * 1MB 分块异步复制：fileio 的 Promise 读写不占 UI 线程，按 ~100ms 节流上报字节进度。
   * `destMode` 决定是新建沙箱文件还是覆盖用户选中的目标。
   */
  private async copyChunked(
    src: string,
    dest: string,
    destMode: number,
    kind: string,
    name: string,
    report: boolean = true
  ): Promise<void> {
    const srcFile = await fs.open(src, fs.OpenMode.READ_ONLY);
    try {
      let total = -1;
      try {
        total = (await fs.stat(srcFile.fd)).size;
      } catch (e) {
        total = -1;
      }
      if (report) {
        this.emitCopyStart(kind, name, total);
      }
      const dstFile = await fs.open(dest, destMode);
      try {
        const buffer = new ArrayBuffer(COPY_CHUNK_SIZE);
        let done = 0;
        let reported = -1;
        let lastReport = Date.now();
        while (true) {
          const readLength = await fs.read(srcFile.fd, buffer);
          if (readLength <= 0) {
            break;
          }
          const options: fs.WriteOptions = { length: readLength };
          await fs.write(dstFile.fd, buffer, options);
          done += readLength;
          const now = Date.now();
          if (report && now - lastReport >= COPY_PROGRESS_INTERVAL_MS) {
            lastReport = now;
            reported = done;
            this.emitCopyProgress(kind, name, total, done);
          }
        }
        if (report && done !== reported) {
          this.emitCopyProgress(kind, name, total, done);
        }
      } finally {
        await fs.close(dstFile);
      }
    } finally {
      await fs.close(srcFile);
    }
  }
}
