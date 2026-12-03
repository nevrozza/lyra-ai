import { Journal } from './Journal';
import { CommandSettings } from './CommandApproval';
import { Skills } from './Skills';
import { McpServers } from './McpServers';
export function Tools(){return <div className="compute-tools-layout"><div className="react-model-side"><Journal/></div><div className="react-model-side"><McpServers/><Skills/><CommandSettings/></div></div>;}
