import { Type } from "typebox";

const BRIDGE_URL = (process.env.PI_BRIDGE_URL || "http://127.0.0.1:4097").replace(/\/+$/, "");

function timezone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

async function createAutomation(payload: Record<string, unknown>) {
  const response = await fetch(`${BRIDGE_URL}/api/experimental/automation`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(payload),
  });
  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new Error(body?.error || `automation creation failed (${response.status})`);
  }
  return body.data;
}

function successText(row: any): string {
  const due = typeof row.nextDueAt === "number"
    ? new Date(row.nextDueAt).toLocaleString()
    : "等待触发";
  return `已创建自动化「${row.name}」\nID: ${row.id}\n下次运行: ${due}`;
}

export default function (pi: any) {
  pi.registerTool({
    name: "automation_create",
    label: "Create automation",
    description:
      "Create a persistent scheduled automation. Prompt automations send a message to the current Pi session at the scheduled time.",
    promptSnippet: "Create a scheduled prompt or shell automation",
    promptGuidelines: [
      "Use automation_create when the user asks to schedule, remind, repeat, or run something later.",
      "For reminders and messages to the user, use automation_create with action prompt and let it target the current session.",
    ],
    parameters: Type.Object({
      name: Type.Optional(Type.String({ description: "Short automation name" })),
      action: Type.Union([Type.Literal("prompt"), Type.Literal("shell")]),
      prompt: Type.Optional(Type.String({ description: "Prompt to send for a prompt action" })),
      command: Type.Optional(Type.String({ description: "Shell command for a shell action" })),
      trigger: Type.Union([Type.Literal("at"), Type.Literal("every"), Type.Literal("cron")]),
      at: Type.Optional(Type.String({ description: "ISO date-time with an offset for an at trigger" })),
      every: Type.Optional(Type.String({ description: "Interval such as 5 minutes or 1 hour" })),
      cron: Type.Optional(Type.String({ description: "Five-field cron expression" })),
      tz: Type.Optional(Type.String({ description: "IANA timezone, such as Asia/Shanghai" })),
      sessionID: Type.Optional(Type.String({ description: "Target session; defaults to the current session" })),
    }),
    async execute(_toolCallId: string, params: any, _signal: AbortSignal, _onUpdate: any, ctx: any) {
      const tz = params.tz || timezone();
      const sessionID = params.sessionID || ctx.sessionManager.getSessionId();
      const trigger: Record<string, unknown> = { type: params.trigger, tz };
      if (params.trigger === "at") trigger.at = params.at;
      if (params.trigger === "every") trigger.every = params.every;
      if (params.trigger === "cron") trigger.cron = params.cron;
      const action = params.action === "shell"
        ? { type: "shell", command: params.command }
        : { type: "prompt", prompt: params.prompt, to: { session: sessionID } };
      const row = await createAutomation({
        name: params.name,
        projectID: ctx.cwd,
        directory: ctx.cwd,
        sessionID,
        tz,
        trigger,
        action,
      });
      return {
        content: [{ type: "text", text: successText(row) }],
        details: row,
      };
    },
  });

  pi.registerCommand("automation", {
    description: "Create a scheduled automation from a natural-language request",
    handler: async (args: string, ctx: any) => {
      const request = args.trim();
      if (!request) {
        ctx.ui.notify("用法：/automation <要定时执行的事情>", "warning");
        return;
      }
      const sessionID = ctx.sessionManager.getSessionId();
      const tz = timezone();
      try {
        // Keep the internal instruction out of the transcript. It still reaches the
        // model as a hidden custom message before the visible user request below.
        await pi.sendMessage(
          {
            customType: "pi-rune-automation-request",
            content: [
              "The user invoked /automation. Create the requested automation now by calling the automation_create tool.",
              "Do not merely explain how to create it and do not wait in this conversation.",
              "Use an absolute ISO timestamp with the local timezone for one-time requests.",
              `Current local time: ${new Date().toString()}`,
              `Current ISO time: ${new Date().toISOString()}`,
              `Timezone: ${tz}`,
              `Current session: ${sessionID}`,
            ].join("\n"),
            display: false,
            details: { source: "pi-rune-automations" },
          },
          { triggerTurn: false },
        );
        // Show the user's command as a normal user message and trigger the turn.
        await pi.sendUserMessage(`/automation ${request}`, { deliverAs: "followUp" });
      } catch (error) {
        ctx.ui.notify(error instanceof Error ? error.message : String(error), "error");
      }
    },
  });
}
