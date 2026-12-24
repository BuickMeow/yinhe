import Foundation
import UIKit
import UniformTypeIdentifiers

/// 文件选择 / 保存的 iOS 实现。
///
/// 只做三件事：弹系统选择器、把文件拷进/拷出沙箱、记住写入位置（security-scoped
/// bookmark，等价于 Android 的持久化 URI 权限）。文件类型策略不在这里——扩展名
/// 白名单由 Dart 的 `core/platform_files.dart` 下发。
final class YinheFileBridge: NSObject, UIDocumentPickerDelegate {
  /// 用户可见的 Documents（导入的文件放这里，Files App 里能看到）。
  static let documentsDirectory: URL = FileManager.default.urls(
    for: .documentDirectory, in: .userDomainMask)[0]
  private let documents: URL
  /// 应用私有状态目录（最近文件/设置/音色库列表，别让用户看到）。
  static let stateDirectory: URL = {
    let fm = FileManager.default
    let base = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
    try? fm.createDirectory(at: base, withIntermediateDirectories: true)
    return base
  }()
  private let channel: FlutterMethodChannel

  /// 当前进行中的动作（delegate 回调据此决定回哪个通道消息）。
  private enum Action {
    case openProject
    case openSoundfont
    case saveProject(name: String, key: String, temp: URL, requestId: UInt64)
    case saveExport(name: String)

    /// 大文件复制事件里的 `kind`。
    var copyKind: String {
      switch self {
      case .openProject: return "open"
      case .openSoundfont: return "soundfont"
      case .saveProject: return "saveProject"
      case .saveExport: return "saveExport"
      }
    }
  }

  private var action: Action?
  private var pendingExts: [String] = []

  /// 新工程首次保存后的目标书签（内存态；切换/新建工程即清空）。
  private var newProjectBookmark: Data?
  /// 写入位置书签：按工程身份（Dart 传入的私有副本路径）索引，避免同名混淆。
  private let bookmarkKeyPrefix = "yinhe.projectBookmark."
  /// 私有副本最初对应的原写入位置（只覆盖回该位置时才回写副本）。
  private let sourceKeyPrefix = "yinhe.projectSource."

  private func bookmarkKey(_ key: String) -> String { bookmarkKeyPrefix + key }
  private func sourceKey(_ key: String) -> String { sourceKeyPrefix + key }

  private func sendProjectSaveEvent(
    _ method: String, requestId: UInt64, value: String, newPath: String? = nil
  ) {
    var payload: [String: Any] = ["requestId": requestId, "value": value]
    if let newPath, !newPath.isEmpty {
      payload["newPath"] = newPath
    }
    send(method, payload)
  }

  /// 大文件复制分块大小（1MB）与进度上报节流间隔（~100ms）。
  private static let copyChunkSize = 1 << 20
  private static let progressIntervalNanos: UInt64 = 100_000_000

  init(channel: FlutterMethodChannel) {
    self.channel = channel
    documents = Self.documentsDirectory
    super.init()
  }

  // MARK: - 通道入口

  func pickProject(exts: [String]) {
    pendingExts = exts
    action = .openProject
    presentOpen(allowed: exts)
  }

  func pickSoundfont(exts: [String]) {
    pendingExts = exts
    action = .openSoundfont
    presentOpen(allowed: exts)
  }

  func saveProject(name: String, saveAs: Bool, key: String, tempPath: String, requestId: UInt64) {
    let temp: URL
    if tempPath.isEmpty {
      temp = tempURL(ext: "")
    } else {
      temp = URL(fileURLWithPath: tempPath)
    }
    // 不是「另存为」且该工程身份记得上次位置：直接覆盖，不弹选择器。
    if !saveAs, let bookmark = bookmark(forKey: key) {
      let fileName = ensureExt(name, "yin")
      overwriteInBackground(
        bookmark: bookmark, with: temp, kind: "saveProject", name: fileName,
        mirrorPath: key
      ) { result in
        switch result {
        case .success:
          self.sendProjectSaveEvent(
            "onProjectSaved", requestId: requestId, value: "ok",
            newPath: key.isEmpty ? nil : key)
        case .failure(let error):
          NSLog("[yinhe] 覆盖保存失败：\(error)")
          self.removeBookmark(forKey: key)
          self.presentExport(
            file: temp, fileName: fileName,
            action: .saveProject(name: name, key: key, temp: temp, requestId: requestId))
        }
      }
      return
    }
    presentExport(
      file: temp, fileName: ensureExt(name, "yin"),
      action: .saveProject(name: name, key: key, temp: temp, requestId: requestId))
  }

  func saveExport(name: String, ext: String, tempPath: String) {
    let temp = tempPath.isEmpty ? tempURL(ext: ext) : URL(fileURLWithPath: tempPath)
    let fileName = ext.isEmpty || name.lowercased().hasSuffix(".\(ext.lowercased())")
      ? name
      : "\(name).\(ext)"
    presentExport(file: temp, fileName: fileName, action: .saveExport(name: fileName))
  }

  func rememberProject(path: String) {
    // 打开/新建工程后，上一个新工程的保存目标不能沿用；已有工程按身份查书签。
    if !path.isEmpty, bookmark(forKey: path) == nil {
      NSLog("[yinhe] 工程无显式保存目标，首次保存将重新选择位置")
    }
    newProjectBookmark = nil
  }

  /// Rust 写临时文件用的路径：每次保存/导出独立命名，取消/重试互不干扰。
  func tempURL(ext: String) -> URL {
    let name = ext.isEmpty
      ? "export_\(UUID().uuidString).yin"
      : "export_tmp_\(UUID().uuidString).\(ext)"
    return FileManager.default.temporaryDirectory.appendingPathComponent(name)
  }

  // MARK: - 选择器

  private func presentOpen(allowed: [String]) {
    // 直接收全部数据文件，扩展名由我们自己按 Dart 下发的白名单校验
    // （系统 UTType 对 .mid/.yin 覆盖不全）。
    let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.data], asCopy: false)
    picker.allowsMultipleSelection = false
    picker.delegate = self
    present(picker)
  }

  private func presentExport(file: URL, fileName: String, action: Action) {
    guard FileManager.default.fileExists(atPath: file.path) else {
      NSLog("[yinhe] 待保存的临时文件不存在：\(file.path)")
      if case .saveProject(_, _, _, let requestId) = action {
        sendProjectSaveEvent("onProjectSaveFailed", requestId: requestId, value: "temp missing")
      }
      return
    }
    // 每次导出独立暂存目录：挑选文件名时不会和上一次同名文件互相覆盖。
    let stageDir = FileManager.default.temporaryDirectory
      .appendingPathComponent("stage_\(UUID().uuidString)", isDirectory: true)
    let named = stageDir.appendingPathComponent(fileName)
    copyInBackground(from: file, to: named, kind: action.copyKind, name: fileName) { ok in
      if !ok {
        NSLog("[yinhe] 准备导出文件失败，改用原临时文件：\(file.path)")
      }
      let exportURL = ok && FileManager.default.fileExists(atPath: named.path)
        ? named : file
      self.presentExportPicker(file: exportURL, action: action)
    }
  }

  private func presentExportPicker(file: URL, action: Action) {
    self.action = action
    let picker = UIDocumentPickerViewController(forExporting: [file], asCopy: true)
    picker.delegate = self
    present(picker)
  }

  private func present(_ picker: UIViewController) {
    DispatchQueue.main.async {
      guard let host = Self.topViewController() else {
        NSLog("[yinhe] 找不到可用的 UIViewController，选择器无法弹出")
        return
      }
      host.present(picker, animated: true)
    }
  }

  private static func topViewController() -> UIViewController? {
    let scene = UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .first { $0.activationState == .foregroundActive } ?? UIApplication.shared
      .connectedScenes.compactMap { $0 as? UIWindowScene }.first
    var vc = scene?.windows.first(where: { $0.isKeyWindow })?.rootViewController
      ?? scene?.windows.first?.rootViewController
    while let presented = vc?.presentedViewController {
      vc = presented
    }
    return vc
  }

  // MARK: - UIDocumentPickerDelegate

  func documentPicker(
    _ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]
  ) {
    guard let url = urls.first, let action else { return }
    self.action = nil
    switch action {
    case .openProject:
      handleOpen(url: url, soundfont: false)
    case .openSoundfont:
      handleOpen(url: url, soundfont: true)
    case .saveProject(let name, let key, let temp, let requestId):
      handleSavePicked(
        url: url, name: name, projectKey: key, temp: temp, requestId: requestId)
    case .saveExport:
      handleSavePicked(url: url, name: url.lastPathComponent, projectKey: nil, temp: nil, requestId: 0)
    }
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    guard let action else { return }
    self.action = nil
    switch action {
    case .openProject, .openSoundfont:
      send("onFilePickCancelled", nil)
    case .saveProject(_, _, _, let requestId):
      sendProjectSaveEvent("onProjectSaveCancelled", requestId: requestId, value: "cancel")
    case .saveExport:
      break
    }
  }

  // MARK: - 打开

  private func handleOpen(url: URL, soundfont: Bool) {
    let name = url.lastPathComponent
    let ext = url.pathExtension.lowercased()
    guard !ext.isEmpty, pendingExts.contains(ext) else {
      send(soundfont ? "onSoundfontRejected" : "onFileRejected", name)
      return
    }
    // security scope 要一直持有到复制完成（以及 .yin 书签创建完），
    // 所以不能像以前那样用完就 defer stop。
    let scoped = url.startAccessingSecurityScopedResource()
    let kind = soundfont ? "soundfont" : "open"
    let safeName = safeFileName(name, fallback: "picked.bin")

    // 已在应用 Documents 内（Files App 中手动导入的副本）：直接使用，不再复制。
    let docsPrefix = documents.standardizedFileURL.path + "/"
    if url.standardizedFileURL.path.hasPrefix(docsPrefix) {
      finishOpen(
        url: url, dest: url, ext: ext, name: name, soundfont: soundfont, scoped: scoped)
      return
    }

    // 不同目录同名文件按源 URL 哈希分目录，避免覆盖彼此和污染最近列表。
    let digest = pathDigestHex(url.absoluteString)
    let dest = documents
      .appendingPathComponent("imports", isDirectory: true)
      .appendingPathComponent(String(digest), isDirectory: true)
      .appendingPathComponent(safeName)

    copyInBackground(from: url, to: dest, kind: kind, name: name) { ok in
      guard ok else {
        if scoped { url.stopAccessingSecurityScopedResource() }
        self.send(soundfont ? "onSoundfontRejected" : "onFileRejected", name)
        return
      }
      self.finishOpen(
        url: url, dest: dest, ext: ext, name: name, soundfont: soundfont, scoped: scoped)
    }
  }

  /// 复制完成后收尾（主线程）：记书签、释放 security scope、通知 Dart。
  private func finishOpen(
    url: URL, dest: URL, ext: String, name: String, soundfont: Bool, scoped: Bool
  ) {
    // .yin 工程按私有副本路径记住原位置（bookmark）及最初来源路径，
    // 「保存」时直接覆盖原文件；只有覆盖回该原文件才刷新私有副本。
    if ext == "yin",
      let data = try? url.bookmarkData(
        options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
    {
      saveBookmark(data, forKey: dest.path)
      UserDefaults.standard.set(url.standardizedFileURL.path, forKey: sourceKey(dest.path))
    }
    if scoped { url.stopAccessingSecurityScopedResource() }
    send(soundfont ? "onSoundFontPicked" : "onFilePicked", dest.path)
  }

  // MARK: - 保存

  private func handleSavePicked(
    url: URL, name: String, projectKey: String?, temp: URL?, requestId: UInt64
  ) {
    let scoped = url.startAccessingSecurityScopedResource()
    guard let oldKey = projectKey else {
      if scoped { url.stopAccessingSecurityScopedResource() }
      _ = name
      send("onExportSaved", url.lastPathComponent)
      return
    }
    // 书签必须在 security scope 内创建；随后停止 scope，后台只操作私有目录。
    let bookmark = try? url.bookmarkData(
      options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
    let sourcePath = url.standardizedFileURL.path
    let docsPrefix = documents.standardizedFileURL.path + "/"
    let newPath: String
    let needCopy: Bool
    if sourcePath.hasPrefix(docsPrefix) {
      // 目标已经在应用 Documents 内：它本身就是可再次打开的工程身份。
      newPath = sourcePath
      needCopy = false
    } else {
      // 外部位置：按目标 URL 建立独立的私有身份副本，不触碰旧工程路径。
      let digest = pathDigestHex(url.absoluteString)
      var fileName = safeFileName(url.lastPathComponent, fallback: "Untitled.yin")
      if !fileName.lowercased().hasSuffix(".yin") {
        fileName += ".yin"
      }
      let dest = documents
        .appendingPathComponent("imports", isDirectory: true)
        .appendingPathComponent(String(digest), isDirectory: true)
        .appendingPathComponent(fileName)
      newPath = dest.path
      needCopy = true
    }
    if scoped { url.stopAccessingSecurityScopedResource() }

    let finishSuccess = {
      if let bookmark {
        self.saveBookmark(bookmark, forKey: newPath)
      }
      UserDefaults.standard.set(sourcePath, forKey: self.sourceKey(newPath))
      if oldKey.isEmpty {
        self.newProjectBookmark = nil
      }
      // 旧工程路径（A）的 bookmark/source 保持原样，另存为不会把它改指 B。
      self.sendProjectSaveEvent(
        "onProjectSaved", requestId: requestId, value: "ok", newPath: newPath)
    }
    guard needCopy else {
      finishSuccess()
      return
    }
    guard let temp else {
      sendProjectSaveEvent("onProjectSaveFailed", requestId: requestId, value: "temp missing")
      return
    }
    let destURL = URL(fileURLWithPath: newPath)
    DispatchQueue.global(qos: .userInitiated).async {
      do {
        try self.stageProjectCopy(from: temp, to: destURL)
      } catch {
        NSLog("[yinhe] 建立新工程身份副本失败：\(error)")
        DispatchQueue.main.async {
          self.sendProjectSaveEvent(
            "onProjectSaveFailed", requestId: requestId, value: "stage failed")
        }
        return
      }
      DispatchQueue.main.async { finishSuccess() }
    }
  }

  // MARK: - 拷贝 / 覆盖

  /// 1MB 分块搬运，按 ~100ms 节流上报进度（在后台队列里跑）。
  private func streamCopy(
    from input: FileHandle, to output: FileHandle, total: Int64, kind: String, name: String
  ) throws {
    var done: Int64 = 0
    var reported: Int64 = -1
    var lastReport = DispatchTime.now()
    while let chunk = try input.read(upToCount: Self.copyChunkSize), !chunk.isEmpty {
      try output.write(contentsOf: chunk)
      done += Int64(chunk.count)
      let now = DispatchTime.now()
      if now.uptimeNanoseconds - lastReport.uptimeNanoseconds >= Self.progressIntervalNanos {
        lastReport = now
        reported = done
        emitCopyProgress(kind: kind, name: name, total: total, done: done)
      }
    }
    if done != reported {
      emitCopyProgress(kind: kind, name: name, total: total, done: done)
    }
  }

  /// 后台整文件复制（导入到沙箱 / 准备导出文件）。
  private func copyInBackground(
    from src: URL, to dst: URL, kind: String, name: String,
    completion: @escaping (Bool) -> Void
  ) {
    let total = fileSize(src)
    emitCopyStart(kind: kind, name: name, total: total)
    DispatchQueue.global(qos: .userInitiated).async {
      let fm = FileManager.default
      var ok = true
      do {
        try fm.createDirectory(
          at: dst.deletingLastPathComponent(), withIntermediateDirectories: true)
        if fm.fileExists(atPath: dst.path) {
          try fm.removeItem(at: dst)
        }
        guard fm.createFile(atPath: dst.path, contents: nil) else {
          throw NSError(
            domain: "yinhe", code: 3,
            userInfo: [NSLocalizedDescriptionKey: "无法创建目标文件"])
        }
        let input = try FileHandle(forReadingFrom: src)
        defer { try? input.close() }
        let output = try FileHandle(forWritingTo: dst)
        defer { try? output.close() }
        try self.streamCopy(from: input, to: output, total: total, kind: kind, name: name)
      } catch {
        NSLog("[yinhe] 复制文件失败：\(error)")
        ok = false
        try? fm.removeItem(at: dst)
      }
      DispatchQueue.main.async { completion(ok) }
    }
  }

  /// 用书签找回原写入位置并在后台覆盖（流式写，不整文件读进内存）。
  ///
  /// 覆盖前先把原件流式备份到私有目录：写入中途失败时恢复原件；恢复失败
  /// 则保留备份文件，绝不无保护地截断唯一原件。
  private func overwriteInBackground(
    bookmark: Data, with src: URL, kind: String, name: String,
    mirrorPath: String,
    completion: @escaping (Result<Void, Error>) -> Void
  ) {
    let target: URL
    do {
      var stale = false
      target = try URL(
        resolvingBookmarkData: bookmark, options: [], relativeTo: nil,
        bookmarkDataIsStale: &stale)
    } catch {
      completion(.failure(error))
      return
    }
    // 外部位置需要 security scope；应用 Documents 内的文件本就有权限，
    // startAccessing 可能返回 false，不能据此直接拒绝（后续读取/写入失败会拒绝覆盖）。
    let scoped = target.startAccessingSecurityScopedResource()
    guard FileManager.default.fileExists(atPath: target.path) else {
      if scoped { target.stopAccessingSecurityScopedResource() }
      completion(
        .failure(
          NSError(
            domain: "yinhe", code: 2,
            userInfo: [NSLocalizedDescriptionKey: "目标文件已被移动或删除"])))
      return
    }
    guard FileManager.default.fileExists(atPath: src.path) else {
      if scoped { target.stopAccessingSecurityScopedResource() }
      completion(
        .failure(
          NSError(
            domain: "yinhe", code: 4,
            userInfo: [NSLocalizedDescriptionKey: "待保存的临时文件不存在"])))
      return
    }
    let total = fileSize(src)
    emitCopyStart(kind: kind, name: name, total: total)
    DispatchQueue.global(qos: .userInitiated).async {
      // 无法备份原件时拒绝覆盖。
      guard let backup = self.backupOriginal(target: target) else {
        if scoped { target.stopAccessingSecurityScopedResource() }
        DispatchQueue.main.async {
          completion(
            .failure(
              NSError(
                domain: "yinhe", code: 5,
                userInfo: [NSLocalizedDescriptionKey: "无法备份原工程，已取消覆盖"])))
        }
        return
      }
      var failure: Error?
      do {
        let input = try FileHandle(forReadingFrom: src)
        defer { try? input.close() }
        let output = try FileHandle(forWritingTo: target)
        defer { try? output.close() }
        try output.truncate(atOffset: 0)
        try self.streamCopy(from: input, to: output, total: total, kind: kind, name: name)
      } catch {
        failure = error
      }
      if let error = failure {
        self.restoreOriginal(target: target, backup: backup)
        if scoped { target.stopAccessingSecurityScopedResource() }
        DispatchQueue.main.async { completion(.failure(error)) }
        return
      }
      try? FileManager.default.removeItem(at: backup)
      let keyURL = mirrorPath.isEmpty ? nil : URL(fileURLWithPath: mirrorPath)
      // 只在覆盖回私有副本最初对应的原文件、且源确实是 .yin 工程时刷新副本。
      // 另存为到新文件后 bookmarks 指向新位置，target 不再是原来源，不能回写旧副本。
      if let keyURL,
        mirrorPath.lowercased().hasSuffix(".yin"),
        UserDefaults.standard.string(forKey: self.sourceKey(mirrorPath))
          == target.standardizedFileURL.path,
        keyURL.standardizedFileURL.path != target.standardizedFileURL.path
      {
        self.mirrorPrivateCopy(key: mirrorPath, temp: src)
      }
      if scoped { target.stopAccessingSecurityScopedResource() }
      DispatchQueue.main.async { completion(.success(())) }
    }
  }

  /// 覆盖前流式备份原件到私有目录；失败返回 nil（调用方应拒绝覆盖）。
  private func backupOriginal(target: URL) -> URL? {
    let dir = Self.stateDirectory.appendingPathComponent("save_backups", isDirectory: true)
    do {
      try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
      let backup = dir.appendingPathComponent("backup_\(UUID().uuidString).bak")
      try copyFileTruncated(from: target, to: backup)
      return backup
    } catch {
      NSLog("[yinhe] 备份原工程失败，拒绝覆盖：\(error)")
      return nil
    }
  }

  /// 写入失败后恢复原件；恢复失败时保留备份并记录路径。
  private func restoreOriginal(target: URL, backup: URL) {
    do {
      try copyFileTruncated(from: backup, to: target)
      try? FileManager.default.removeItem(at: backup)
      NSLog("[yinhe] 覆盖保存失败，已恢复原工程")
    } catch {
      NSLog("[yinhe] 恢复原工程失败，备份保留在 \(backup.path)：\(error)")
    }
  }

  /// 流式覆盖写入（先截断目标；目标不存在则创建），不发送进度事件。
  private func copyFileTruncated(from src: URL, to dst: URL) throws {
    let fm = FileManager.default
    try fm.createDirectory(at: dst.deletingLastPathComponent(), withIntermediateDirectories: true)
    if !fm.fileExists(atPath: dst.path) {
      guard fm.createFile(atPath: dst.path, contents: nil) else {
        throw NSError(
          domain: "yinhe", code: 3,
          userInfo: [NSLocalizedDescriptionKey: "无法创建目标文件"])
      }
    }
    let input = try FileHandle(forReadingFrom: src)
    defer { try? input.close() }
    let output = try FileHandle(forWritingTo: dst)
    defer { try? output.close() }
    try output.truncate(atOffset: 0)
    while let chunk = try input.read(upToCount: Self.copyChunkSize), !chunk.isEmpty {
      try output.write(contentsOf: chunk)
    }
  }

  /// 另存为/首次保存：把临时文件原子落到新私有工程身份路径。
  private func stageProjectCopy(from src: URL, to dst: URL) throws {
    let fm = FileManager.default
    try fm.createDirectory(
      at: dst.deletingLastPathComponent(), withIntermediateDirectories: true)
    let tmp = dst.deletingLastPathComponent()
      .appendingPathComponent(dst.lastPathComponent + ".save.tmp")
    if fm.fileExists(atPath: tmp.path) {
      try fm.removeItem(at: tmp)
    }
    do {
      try copyFileTruncated(from: src, to: tmp)
      if fm.fileExists(atPath: dst.path) {
        _ = try fm.replaceItemAt(dst, withItemAt: tmp)
      } else {
        try fm.moveItem(at: tmp, to: dst)
      }
    } catch {
      try? fm.removeItem(at: tmp)
      throw error
    }
  }

  private func safeFileName(_ name: String, fallback: String) -> String {
    let cleaned = name
      .replacingOccurrences(of: "/", with: "_")
      .replacingOccurrences(of: "\0", with: "_")
      .trimmingCharacters(in: .whitespacesAndNewlines)
    if cleaned.isEmpty || cleaned == "." || cleaned == ".." {
      return fallback
    }
    return cleaned
  }

  /// 保存成功后同步工程私有副本（仅应用 Documents 内 .yin 路径），供最近列表再次打开。
  private func mirrorPrivateCopy(key: String, temp: URL) {
    guard !key.isEmpty, key.lowercased().hasSuffix(".yin") else { return }
    let dest = URL(fileURLWithPath: key)
    guard dest.standardizedFileURL.path != temp.standardizedFileURL.path else { return }
    guard dest.standardizedFileURL.path.hasPrefix(documents.standardizedFileURL.path + "/")
    else { return }
    do {
      try stageProjectCopy(from: temp, to: dest)
    } catch {
      NSLog("[yinhe] 同步工程私有副本失败(\(dest.path))：\(error)")
    }
  }

  private func pathDigestHex(_ text: String) -> String {
    // 仅用于按来源分目录，不涉及安全凭证；取稳定的 64 位 FNV-1a 十六进制即可。
    var hash: UInt64 = 0xcbf29ce484222325
    for byte in text.utf8 {
      hash ^= UInt64(byte)
      hash = hash &* 0x100000001b3
    }
    return String(format: "%016llx", hash)
  }

  private func fileSize(_ url: URL) -> Int64 {
    guard let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
      let size = attrs[.size] as? NSNumber
    else {
      return -1
    }
    return size.int64Value
  }

  // MARK: - 通道回调（统一切主线程）

  private func send(_ method: String, _ arguments: Any?) {
    if Thread.isMainThread {
      channel.invokeMethod(method, arguments: arguments)
    } else {
      DispatchQueue.main.async { [weak self] in
        self?.channel.invokeMethod(method, arguments: arguments)
      }
    }
  }

  private func emitCopyStart(kind: String, name: String, total: Int64) {
    send("onCopyStart", ["kind": kind, "name": name, "total": total])
  }

  private func emitCopyProgress(kind: String, name: String, total: Int64, done: Int64) {
    send("onCopyProgress", ["kind": kind, "name": name, "total": total, "done": done])
  }

  // MARK: - 书签存储（按工程身份路径索引，空路径 = 当前新工程）

  private func bookmark(forKey key: String) -> Data? {
    if key.isEmpty { return newProjectBookmark }
    return UserDefaults.standard.data(forKey: bookmarkKey(key))
  }

  private func saveBookmark(_ data: Data, forKey key: String) {
    if key.isEmpty {
      newProjectBookmark = data
    } else {
      UserDefaults.standard.set(data, forKey: bookmarkKey(key))
    }
  }

  private func removeBookmark(forKey key: String) {
    if key.isEmpty {
      newProjectBookmark = nil
    } else {
      UserDefaults.standard.removeObject(forKey: bookmarkKey(key))
    }
  }

  private func ensureExt(_ name: String, _ ext: String) -> String {
    name.lowercased().hasSuffix(".\(ext)") ? name : "\(name).\(ext)"
  }
}
