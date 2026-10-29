import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Progress } from "@/components/ui/progress";
import { cn } from "@/lib/utils";

/** 临时组件预览页：验证官方 shadcn 组件 + 浅色主题效果（不依赖 Tauri 后端） */
export default function Preview() {
  return (
    <div className="min-h-screen bg-background p-8">
      <h1 className="mb-6 text-2xl font-semibold">
        shadcn 官方组件预览（浅色主题）
      </h1>
      <p className="mb-8 text-sm text-muted-foreground">
        背景应为浅灰 #f5f5f5，按钮主色应为蓝 #1a73e8。若整体偏深黑，说明主题被 Nova 覆盖。
      </p>

      <Section title="Button">
        <Button variant="default">默认按钮</Button>
        <Button variant="outline">描边</Button>
        <Button variant="secondary">次级</Button>
        <Button variant="ghost">幽灵</Button>
        <Button variant="destructive">危险</Button>
        <Button variant="link">链接</Button>
        <Button size="sm">小尺寸</Button>
        <Button size="lg">大尺寸</Button>
        <Button size="icon" aria-label="图标">
          ✕
        </Button>
      </Section>

      <Section title="Input">
        <Input placeholder="搜索包名或描述…" className="w-64" />
        <Input defaultValue="带默认值" className="w-64" disabled />
      </Section>

      <Section title="Badge（含业务状态变体）">
        <Badge variant="default">默认</Badge>
        <Badge variant="outline">描边</Badge>
        <Badge variant="secondary">次级</Badge>
        <Badge variant="available">可用</Badge>
        <Badge variant="installed">已安装</Badge>
        <Badge variant="upgradable">可升级</Badge>
        <Badge variant="destructive">危险</Badge>
      </Section>

      <Section title="Checkbox + Label">
        <div className="flex items-center gap-2">
          <Checkbox id="demo" />
          <Label htmlFor="demo">同意安装所选包</Label>
        </div>
      </Section>

      <Section title="Separator">
        <div className="flex items-center gap-2">
          <span>左</span>
          <Separator className="w-8" />
          <span>右</span>
        </div>
      </Section>

      <Section title="Card">
        <Card className="w-72">
          <CardHeader>
            <CardTitle>bash</CardTitle>
            <CardDescription>GNU Bourne Again SHell</CardDescription>
          </CardHeader>
          <CardContent>核心系统 shell，几乎必装。</CardContent>
        </Card>
      </Section>

      <Section title="AlertDialog（危险确认）">
        <AlertDialog>
          <AlertDialogTrigger asChild>
            <Button variant="destructive">卸载所选包</Button>
          </AlertDialogTrigger>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>确认卸载 bash？</AlertDialogTitle>
              <AlertDialogDescription>
                卸载后可能影响系统稳定性，此操作不可撤销。
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>取消</AlertDialogCancel>
              <AlertDialogAction>确认卸载</AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </Section>

      <Section title="Select + Tabs + Progress">
        <Select defaultValue="stable">
          <SelectTrigger className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="stable">稳定版</SelectItem>
            <SelectItem value="testing">测试版</SelectItem>
            <SelectItem value="backports">Backports</SelectItem>
          </SelectContent>
        </Select>
        <Tabs defaultValue="info" className="w-64">
          <TabsList>
            <TabsTrigger value="info">信息</TabsTrigger>
            <TabsTrigger value="files">文件</TabsTrigger>
          </TabsList>
          <TabsContent value="info" className="text-sm text-muted-foreground">
            包的基本信息
          </TabsContent>
          <TabsContent value="files" className="text-sm text-muted-foreground">
            文件清单
          </TabsContent>
        </Tabs>
        <Progress value={62} className="w-40" />
      </Section>

      <Section title="Skeleton（加载骨架）">
        <div className="space-y-2 w-64">
          <Skeleton className="h-4 w-full" />
          <Skeleton className="h-4 w-2/3" />
          <Skeleton className="h-20 w-full" />
        </div>
      </Section>
    </div>
  );
}

function Section({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  return (
    <div className="mb-8">
      <h2 className="mb-3 text-sm font-medium text-muted-foreground">{title}</h2>
      <div className={cn("flex flex-wrap items-center gap-3 rounded-lg border bg-card p-4")}>
        {children}
      </div>
    </div>
  );
}
