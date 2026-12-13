/**
 * 设置中心图标映射（lucide）：侧边栏导航与分区标题共用，
 * 独立成文件避免 sections/index.ts 与分区组件循环依赖。
 */
import {
  Blocks,
  Bot,
  Cpu,
  FolderOpen,
  ImagePlus,
  Settings,
  Search,
  Server,
  Smartphone,
  SquarePen,
  UsersRound,
  type LucideIcon,
} from 'lucide-react';

/** 设置分类图标，key 对应 sections/index.ts 的 section id（含合并后子区块用到的旧 id） */
export const SECTION_ICONS: Record<string, LucideIcon> = {
  general: Settings,
  account: UsersRound,
  remote: Smartphone,
  models: Cpu,
  agent: Bot,
  extensions: Blocks,
  serve: Server,
  memory: Bot,
  search: Search,
  'image-gen': ImagePlus,
  editor: SquarePen,
  workspace: FolderOpen,
};
